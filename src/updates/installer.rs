//! User-initiated Windows upgrades only. The only destination is the running
//! copy; neither the executable path nor any launch arguments come from GitHub.
use super::{asset_url, client, stable, Release, CURRENT};
use reqwest::{blocking::Response, header::LOCATION, Url};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    ptr::null,
    time::Duration,
};
use tempfile::TempDir;
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Storage::FileSystem::{
        GetFileInformationByHandle, ReplaceFileW, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ,
    },
    System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
};

const LIMIT: u64 = 96 * 1024 * 1024;
const INVALID: &str = "更新包校验失败，未安装。";
const NETWORK: &str = "下载失败，请检查网络后重试。";
const ACCESS: &str = "无法更新当前位置，请检查文件夹写入权限或手动安装。";
const CHANGED: &str = "磁盘上的分栏程序已更换，请退出后重新打开。";
const ROLLBACK: &str = "新版本启动失败，已恢复旧版。";
const RECOVER: &str = "未能自动恢复。请检查程序目录内 CodexPanes-backup- 开头的备份文件夹。";

pub struct Staged {
    folder: TempDir,
    installed: PathBuf,
    original: ImageId,
    digest: String,
}

// A portable copy can be replaced manually while the old one is still running.
// Do not overwrite that newer installation with the old process's download.
#[derive(Clone, Copy, PartialEq)]
pub struct ImageId(u32, u32, u32);

impl ImageId {
    pub fn current() -> Option<Self> {
        Self::read(&std::env::current_exe().ok()?)
    }
    fn read(path: &Path) -> Option<Self> {
        if !ordinary_exe(path) {
            return None;
        }
        let file = File::open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file remains open and info is writable through the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || (info.nFileIndexHigh == 0 && info.nFileIndexLow == 0)
        {
            return None;
        }
        Some(Self(
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }
}

// Open the old process for synchronization only, never terminate it. The
// existing single-instance event is released automatically when it exits.
pub fn wait_for_previous(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !process.is_null() {
            WaitForSingleObject(process, 15000);
            CloseHandle(process);
        }
    }
}

fn allowed_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn request(release: &Release) -> Result<Response, &'static str> {
    let client = client().map_err(|_| NETWORK)?;
    let mut url = Url::parse(&asset_url(&release.version)).map_err(|_| INVALID)?;
    for _ in 0..4 {
        if !allowed_download(&url) {
            return Err(INVALID);
        }
        let response = client
            .get(url.clone())
            .timeout(Duration::from_secs(180))
            .send()
            .map_err(|_| NETWORK)?;
        if response.status().is_redirection() {
            let to = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(INVALID)?;
            url = url.join(to).map_err(|_| INVALID)?;
            continue;
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(NETWORK);
        }
        if response
            .content_length()
            .is_some_and(|n| n == 0 || n > LIMIT)
        {
            return Err(INVALID);
        }
        return Ok(response);
    }
    Err(NETWORK)
}

fn ordinary_exe(path: &Path) -> bool {
    matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        && path.is_absolute()
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

// Keep the final verified file open against replacement until CreateProcess.
fn verified(path: &Path, digest: &str) -> Result<File, &'static str> {
    if !ordinary_exe(path) {
        return Err(INVALID);
    }
    let mut f = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| ACCESS)?;
    let mut hash = Sha256::new();
    let len = io::copy(&mut f.by_ref().take(LIMIT + 1), &mut hash).map_err(|_| ACCESS)?;
    if len == 0 || len > LIMIT || format!("{:x}", hash.finalize()) != digest {
        return Err(INVALID);
    }
    Ok(f)
}

impl Staged {
    pub fn download(release: &Release, original: Option<ImageId>) -> Result<Self, &'static str> {
        let digest = release.digest.clone().ok_or(INVALID)?;
        if stable(&format!("v{}", release.version)) != Some(release.version.clone())
            || release.version <= semver::Version::parse(CURRENT).map_err(|_| INVALID)?
        {
            return Err(INVALID);
        }
        let installed = std::env::current_exe().map_err(|_| ACCESS)?;
        let original = original.ok_or(ACCESS)?;
        if ImageId::read(&installed) != Some(original) {
            return Err(CHANGED);
        }
        let folder = tempfile::Builder::new()
            .prefix("CodexPanes-backup-")
            .tempdir_in(installed.parent().ok_or(ACCESS)?)
            .map_err(|_| ACCESS)?;
        let path = folder.path().join("update.exe");
        let mut output = File::create_new(&path).map_err(|_| ACCESS)?;
        let mut response = request(release)?.take(LIMIT + 1);
        let len = io::copy(&mut response, &mut output).map_err(|_| NETWORK)?;
        if len == 0 || len > LIMIT {
            return Err(INVALID);
        }
        output.sync_all().map_err(|_| ACCESS)?;
        drop(output);
        verified(&path, &digest)?;
        Ok(Self {
            folder,
            installed,
            original,
            digest,
        })
    }

    pub fn restart(self) -> Result<(), &'static str> {
        self.apply(|path| {
            let mut command = Command::new(path);
            command
                .arg("--after-update")
                .arg(std::process::id().to_string());
            if std::env::args_os().skip(1).any(|arg| arg == "--follow") {
                command.arg("--follow");
            }
            command.spawn().map(|_| ())
        })
    }

    fn apply(self, start: impl FnOnce(&Path) -> io::Result<()>) -> Result<(), &'static str> {
        let Self {
            folder,
            installed,
            original,
            digest,
        } = self;
        let update = folder.path().join("update.exe");
        let backup = folder.path().join("CodexPanes.exe.bak");
        verified(&update, &digest)?;
        if ImageId::read(&installed) != Some(original) {
            return Err(CHANGED);
        }
        if replace(&installed, &update, Some(&backup)).is_err() {
            // ReplaceFileW can fail after moving the previous file.
            if backup.exists() {
                let _ = folder.keep();
                if !installed.exists() {
                    return Err(RECOVER);
                }
            }
            return Err(ACCESS);
        }
        let result = verified(&installed, &digest)
            .and_then(|_guard| start(&installed).map_err(|_| ROLLBACK));
        if let Err(error) = result {
            if replace(&installed, &backup, None).is_err() {
                let _ = folder.keep();
                return Err(RECOVER);
            }
            return Err(error);
        }
        // The old image can still be mapped until this process exits.
        let _ = folder.keep();
        Ok(())
    }
}

fn replace(target: &Path, source: &Path, backup: Option<&Path>) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (target, source, backup) = (wide(target), wide(source), backup.map(wide));
    // SAFETY: the three independent paths live through the call. ReplaceFileW
    // keeps the destination ACL and never needs elevation or a shell.
    let ok = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            backup.as_ref().map_or(null(), |b| b.as_ptr()),
            0,
            null(),
            null(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn fixture() -> (TempDir, Staged) {
        let home = tempfile::tempdir().unwrap();
        let installed = home.path().join("CodexPanes.exe");
        fs::write(&installed, b"old").unwrap();
        let folder = tempfile::tempdir_in(home.path()).unwrap();
        fs::write(folder.path().join("update.exe"), b"new").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"new"));
        let original = ImageId::read(&installed).unwrap();
        (
            home,
            Staged {
                installed,
                folder,
                original,
                digest,
            },
        )
    }
    #[test]
    fn a_manually_updated_exe_is_never_overwritten() {
        let (_home, stage) = fixture();
        let dest = stage.installed.clone();
        fs::rename(&dest, dest.with_extension("moved")).unwrap();
        fs::write(&dest, b"other update").unwrap();
        assert_eq!(stage.apply(|_| panic!("must not launch")), Err(CHANGED));
        assert_eq!(fs::read(&dest).unwrap(), b"other update");
    }

    #[test]
    fn bad_digest_never_replaces_or_starts() {
        let (_home, update) = fixture();
        let dest = update.installed.clone();
        fs::write(update.folder.path().join("update.exe"), b"corrupt").unwrap();
        assert_eq!(update.apply(|_| panic!("should not start")), Err(INVALID));
        assert_eq!(fs::read(dest).unwrap(), b"old");
    }

    // A second copy of the test runner acts as the live portable executable.
    // The replacement is also our test runner; no user installation is involved.
    #[test]
    fn upgrades_a_running_portable_copy() {
        const MARKER: &str = "PANES_TEST_HANDOFF_FOLDER";
        const TEST: &str = "updates::installer::tests::upgrades_a_running_portable_copy";
        let exe = std::env::current_exe().unwrap();
        if let Some(sandbox) = std::env::var_os(MARKER) {
            let sandbox = PathBuf::from(sandbox);
            assert_eq!(exe, sandbox.join("test-pane.exe"));
            assert!(sandbox.starts_with(std::env::temp_dir()));
            assert!(sandbox.join("fixture-only").exists());
            if let Ok(parent) = std::env::var("PANES_TEST_WAIT_PID") {
                wait_for_previous(parent.parse().unwrap());
                fs::write(sandbox.join("restarted"), b"done").unwrap();
                return;
            }
            let folder = tempfile::tempdir_in(&sandbox).unwrap();
            let staged = folder.path().join("update.exe");
            fs::copy(&exe, &staged).unwrap();
            let digest = format!("{:x}", Sha256::digest(fs::read(&staged).unwrap()));
            let update = Staged {
                folder,
                original: ImageId::current().unwrap(),
                installed: exe.clone(),
                digest,
            };
            update
                .apply(|file| {
                    Command::new(file)
                        .args(["--exact", TEST])
                        .env("PANES_TEST_WAIT_PID", std::process::id().to_string())
                        .stdout(std::process::Stdio::null())
                        .spawn()
                        .map(|_| ())
                })
                .unwrap();
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("test-pane.exe");
        fs::write(tmp.path().join("fixture-only"), b"").unwrap();
        fs::copy(&exe, &file).unwrap();
        let original = ImageId::read(&file).unwrap();
        let status = Command::new(&file)
            .args(["--exact", TEST])
            .env(MARKER, tmp.path())
            .env_remove("PANES_TEST_WAIT_PID")
            .status()
            .unwrap();
        assert!(status.success());
        for _ in 0..100 {
            if tmp.path().join("restarted").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(tmp.path().join("restarted").exists());
        assert!(ImageId::read(&file).is_some_and(|id| id != original));
    }
    #[test]
    fn replaces_only_the_chosen_copy_and_rolls_back_on_launch_error() {
        for fail in [false, true] {
            let (_home, update) = fixture();
            let dest = update.installed.clone();
            let backup = update.folder.path().join("CodexPanes.exe.bak");
            let result = update.apply(|path| {
                assert_eq!(path, dest);
                assert_eq!(fs::read(path).unwrap(), b"new");
                if fail {
                    Err(io::Error::other("mock launch failure"))
                } else {
                    Ok(())
                }
            });
            if fail {
                assert_eq!(result, Err(ROLLBACK));
                assert_eq!(fs::read(dest).unwrap(), b"old");
            } else {
                result.unwrap();
                assert_eq!(fs::read(backup).unwrap(), b"old");
                assert_eq!(fs::read(dest).unwrap(), b"new");
            }
        }
    }
    #[test]
    fn rejects_other_download_origins() {
        for invalid in [
            "http://github.com/file",
            "https://github.com:8443/file",
            "https://github.com.other.org/file",
            "https://example.org/file",
        ] {
            assert!(!allowed_download(&Url::parse(invalid).unwrap()));
        }
    }

    #[test]
    fn no_downgrade_or_reinstall() {
        for version in ["1.0.0", CURRENT] {
            let info = Release {
                version: semver::Version::parse(version).unwrap(),
                digest: Some("0".repeat(64)),
            };
            assert!(matches!(Staged::download(&info, None), Err(INVALID)));
        }
    }

    #[test]
    #[ignore = "downloads a published release for a digest check only; no install"]
    fn published_binary_matches_release_checksum() {
        let release = super::super::latest(&client().unwrap()).unwrap();
        let mut response = request(&release).unwrap().take(LIMIT + 1);
        let mut sha = Sha256::new();
        let size = io::copy(&mut response, &mut sha).unwrap();
        assert!((1..=LIMIT).contains(&size));
        assert_eq!(format!("{:x}", sha.finalize()), release.digest.unwrap());
        println!("verified Windows v{}, {size} bytes", release.version);
    }
}
