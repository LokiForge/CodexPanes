//! Install a verified Apple Silicon bundle beside the running app. No
//! privileged helper, login item changes or modifications to ChatGPT.
use super::{
    package, release_digest, request, Release, ACCESS, CHANGED, CURRENT, INVALID, LIMIT, NETWORK,
    RECOVER, ROLLBACK,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{c_char, c_void, CString},
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const EXECUTABLE: &str = "Contents/MacOS/CodexPanes";
const MANUAL: &str = "请把分栏拖到可写的「应用程序」目录后再更新，或从发布页手动安装。";

extern "C" {
    fn cp_macos_check_update(path: *const c_char, version: *const c_char) -> u8;
    fn cp_macos_launch_update(
        path: *const c_char,
        context: *mut c_void,
        finish: extern "C" fn(*mut c_void, u8),
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ImageId {
    volume: u64,
    directory: u64,
    executable: u64,
}

fn installed_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.ancestors().nth(3)?;
    if !exe.is_absolute()
        || bundle.extension()? != "app"
        || bundle.join(EXECUTABLE) != exe
        || bundle.iter().any(|name| name == "AppTranslocation")
    {
        return None;
    }
    Some(bundle.to_owned())
}

impl ImageId {
    pub fn current() -> Option<Self> {
        Self::read(&installed_bundle()?)
    }

    fn read(bundle: &Path) -> Option<Self> {
        // Never exchange a link or follow a substituted Contents directory.
        let folder = bundle.symlink_metadata().ok()?;
        let exe = bundle.join(EXECUTABLE);
        let file = exe.symlink_metadata().ok()?;
        if !folder.is_dir()
            || !file.is_file()
            || folder.dev() != file.dev()
            || exe.canonicalize().ok()? != bundle.canonicalize().ok()?.join(EXECUTABLE)
        {
            return None;
        }
        Some(Self {
            volume: folder.dev(),
            directory: folder.ino(),
            executable: file.ino(),
        })
    }
}

fn checked_bundle(path: &Path, version: &str) -> Result<CString, &'static str> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| MANUAL)?;
    let version = CString::new(version).map_err(|_| INVALID)?;
    // SAFETY: both strings are live for this synchronous Foundation call.
    if unsafe { cp_macos_check_update(path.as_ptr(), version.as_ptr()) } == 0 {
        return Err("Mac 应用标识、版本或代码签名校验失败，未安装。");
    }
    Ok(path)
}

fn exchange(a: &CString, b: &CString) -> bool {
    // SAFETY: both names are NUL-terminated absolute paths on the same
    // volume. RENAME_SWAP leaves both paths in place if the operation fails.
    unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) == 0 }
}

pub struct Staged {
    folder: TempDir,
    installed: PathBuf,
    original: ImageId,
    replacement: ImageId,
    version: String,
}

impl Staged {
    pub fn download(release: &Release, original: Option<ImageId>) -> Result<Self, &'static str> {
        let digest = release_digest(release)?;
        let installed = installed_bundle().ok_or(MANUAL)?;
        let original = original.ok_or(MANUAL)?;
        if ImageId::read(&installed) != Some(original) {
            return Err(CHANGED);
        }
        checked_bundle(&installed, CURRENT)?;
        let folder = tempfile::Builder::new()
            .prefix("CodexPanes-backup-")
            .tempdir_in(installed.parent().ok_or(MANUAL)?)
            .map_err(|_| MANUAL)?;
        let mut bytes = Vec::new();
        request(release)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| NETWORK)?;
        if bytes.is_empty()
            || bytes.len() as u64 > LIMIT
            || format!("{:x}", Sha256::digest(&bytes)) != digest
        {
            return Err(INVALID);
        }
        let candidate = folder.path().join("CodexPanes.app");
        package::unpack(&bytes, &candidate)?;
        let version = release.version.to_string();
        checked_bundle(&candidate, &version)?;
        let replacement = ImageId::read(&candidate).ok_or(INVALID)?;
        Ok(Self {
            folder,
            installed,
            original,
            replacement,
            version,
        })
    }

    pub fn restart(self, complete: impl FnOnce(Result<(), &'static str>) + Send + 'static) {
        let handoff = match self.swap() {
            Ok(handoff) => handoff,
            Err(error) => return complete(Err(error)),
        };
        let target = handoff.live.clone();
        let pending = Box::new(Pending {
            handoff,
            complete: Box::new(complete),
        });
        // SAFETY: AppKit copies the URL synchronously, and hands the boxed
        // state to finished exactly once, including immediate failure.
        unsafe { cp_macos_launch_update(target.as_ptr(), Box::into_raw(pending).cast(), finished) };
    }

    fn swap(self) -> Result<Handoff, &'static str> {
        let candidate = self.folder.path().join("CodexPanes.app");
        if ImageId::read(&self.installed) != Some(self.original)
            || ImageId::read(&candidate) != Some(self.replacement)
        {
            return Err(CHANGED);
        }
        let live = checked_bundle(&self.installed, CURRENT)?;
        let staged = checked_bundle(&candidate, &self.version)?;
        if !exchange(&live, &staged) {
            return Err(ACCESS);
        }
        // The temporary folder now contains the user's previous application.
        // Do not let a TempDir destructor delete it, even if launch fails.
        let _ = self.folder.keep();
        let handoff = Handoff {
            live,
            staged,
            installed: self.installed,
            candidate,
            original: self.original,
            replacement: self.replacement,
        };
        if !handoff.unchanged() {
            return Err(RECOVER);
        }
        Ok(handoff)
    }
}

struct Handoff {
    live: CString,
    staged: CString,
    installed: PathBuf,
    candidate: PathBuf,
    original: ImageId,
    replacement: ImageId,
}

impl Handoff {
    fn unchanged(&self) -> bool {
        ImageId::read(&self.installed) == Some(self.replacement)
            && ImageId::read(&self.candidate) == Some(self.original)
    }

    fn finish(self, launched: bool) -> Result<(), &'static str> {
        if !self.unchanged() {
            return Err(RECOVER);
        }
        if !launched && !exchange(&self.live, &self.staged) {
            return Err(RECOVER);
        }
        // Avoid registering a second selectable copy of the bundle.
        let suffix = if launched { "app.bak" } else { "app.failed" };
        let _ = fs::rename(&self.candidate, self.candidate.with_extension(suffix));
        if launched {
            Ok(())
        } else {
            Err(ROLLBACK)
        }
    }
}

struct Pending {
    handoff: Handoff,
    complete: Box<dyn FnOnce(Result<(), &'static str>) + Send>,
}

extern "C" fn finished(context: *mut c_void, launched: u8) {
    // SAFETY: the bridge returns the unique pointer passed to it in restart.
    let Pending { handoff, complete } = *unsafe { Box::from_raw(context.cast::<Pending>()) };
    complete(handoff.finish(launched != 0));
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run on a Mac builder against two disposable copies of its freshly
    // signed package. Simulate both LaunchServices outcomes without opening it.
    #[test]
    #[ignore = "requires the macOS build ZIP for this exact version"]
    fn verify_apple_update_transaction() {
        let bytes = fs::read(std::env::var_os("PANES_TEST_MAC_PACKAGE").unwrap()).unwrap();
        for launched in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let installed = root.path().join("CodexPanes.app");
            let folder = tempfile::tempdir_in(root.path()).unwrap();
            let candidate = folder.path().join("CodexPanes.app");
            package::unpack(&bytes, &installed).unwrap();
            package::unpack(&bytes, &candidate).unwrap();
            assert!(checked_bundle(&candidate, "wrong-version").is_err());
            let original = ImageId::read(&installed).unwrap();
            let replacement = ImageId::read(&candidate).unwrap();
            assert!(original != replacement);
            let stage = Staged {
                folder,
                installed: installed.clone(),
                original,
                replacement,
                version: CURRENT.into(),
            };
            let handoff = stage.swap().unwrap();
            assert!(ImageId::read(&installed) == Some(replacement));
            let result = handoff.finish(launched);
            if launched {
                result.unwrap();
                assert!(ImageId::read(&candidate.with_extension("app.bak")) == Some(original));
                assert!(ImageId::read(&installed) == Some(replacement));
            } else {
                assert_eq!(result, Err(ROLLBACK));
                assert!(ImageId::read(&installed) == Some(original));
            }
            checked_bundle(&installed, CURRENT).unwrap();
        }
    }
}
