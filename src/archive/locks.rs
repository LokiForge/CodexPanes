//! Park only the writer markers for the explicit archive operation. A rename
//! preserves the original file (and any handles to it), unlike copying a
//! locked file. It does NOT stop a writer or make concurrent writes safe.
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

// A writer can create a new marker before rollback. Never replace it, even
// if another process creates it between checking the path and renaming.
#[cfg(windows)]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both UTF-16 paths stay NUL-terminated for the call. No
    // MOVEFILE_REPLACE_EXISTING or cross-volume copy is permitted.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both buffers live for this call. RENAME_EXCL refuses overwrite.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ordinary(path: &Path, directory: bool) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    let valid = if directory {
        meta.is_dir()
    } else {
        meta.is_file() && meta.len() == 0
    };
    if !valid {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(true)
}

struct Marker {
    id: Uuid,
    original: PathBuf,
    backup: PathBuf,
}

#[derive(Default)]
pub(super) struct Parked(Vec<Marker>);

impl Parked {
    pub(super) fn prepare(&mut self, home: &Path, ids: &[Uuid]) -> io::Result<()> {
        let dir = home.join("thread-writer-locks");
        if !ordinary(&dir, true)? {
            return Ok(());
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        self.0.reserve(ids.len());
        for &id in ids {
            let original = dir.join(format!("{id}.lock"));
            if !ordinary(&original, false)? {
                continue;
            }
            // This is the backup itself, not another writer lock. There is
            // never a need to enumerate the folder or touch .coordination.lock.
            let backup = dir.join(format!("{id}.panes-{timestamp}-{pid}.bak"));
            match move_exclusive(&original, &backup) {
                Ok(()) => self.0.push(Marker {
                    id,
                    original,
                    backup,
                }),
                // A writer that has exited may already have removed its marker.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub(super) fn backups(&self) -> impl Iterator<Item = (Uuid, PathBuf)> + '_ {
        self.0.iter().map(|m| (m.id, m.backup.clone()))
    }

    // Parent success does not imply that every descendant was archived.
    // A conflict leaves the original file under its backup name.
    pub(super) fn finish(&mut self, archived: &HashSet<Uuid>) -> bool {
        let mut restored = true;
        for marker in self.0.drain(..).rev() {
            if !archived.contains(&marker.id) {
                restored &= ordinary(&marker.backup, false).is_ok_and(|exists| exists)
                    && move_exclusive(&marker.backup, &marker.original).is_ok();
            }
        }
        restored
    }
}

impl Drop for Parked {
    fn drop(&mut self) {
        self.finish(&HashSet::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: Uuid = Uuid::from_u128(1);
    const CHILD: Uuid = Uuid::from_u128(2);
    const OTHER: Uuid = Uuid::from_u128(3);

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("thread-writer-locks");
        fs::create_dir(&dir).unwrap();
        for id in [PARENT, CHILD, OTHER] {
            fs::File::create(dir.join(format!("{id}.lock"))).unwrap();
        }
        fs::write(dir.join(".coordination.lock"), b"untouched").unwrap();
        (home, dir)
    }

    #[test]
    fn active_writer_can_stay_open_and_rollback_preserves_the_held_file() {
        let (home, dir) = fixture();
        let name = dir.join(format!("{PARENT}.lock"));
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        owner.try_lock().unwrap();
        {
            let mut action = Parked::default();
            action.prepare(home.path(), &[PARENT]).unwrap();
            assert!(!name.exists());
            assert!(action.0[0].backup.is_file());
            assert!(dir.join(format!("{OTHER}.lock")).is_file());
            assert_eq!(
                fs::read(dir.join(".coordination.lock")).unwrap(),
                b"untouched"
            );
        }
        let restored = fs::File::options()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        assert!(matches!(
            restored.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(owner);
        restored.try_lock().unwrap();
    }

    #[test]
    fn partial_archive_only_restores_missing_descendants() {
        let (home, dir) = fixture();
        let mut action = Parked::default();
        action.prepare(home.path(), &[PARENT, CHILD]).unwrap();
        let backup = action.0[0].backup.clone();
        assert!(action.finish(&HashSet::from([PARENT])));
        assert!(backup.is_file());
        assert!(!dir.join(format!("{PARENT}.lock")).exists());
        assert!(dir.join(format!("{CHILD}.lock")).is_file());
    }

    #[test]
    fn recovery_never_overwrites_a_replacement_even_after_drop() {
        let (home, dir) = fixture();
        let mut action = Parked::default();
        action.prepare(home.path(), &[PARENT]).unwrap();
        let backup = action.0[0].backup.clone();
        let name = dir.join(format!("{PARENT}.lock"));
        fs::write(&name, b"new owner").unwrap();
        assert!(!action.finish(&HashSet::new()));
        drop(action);
        assert_eq!(fs::read(name).unwrap(), b"new owner");
        assert!(backup.is_file());
    }

    #[test]
    fn unknown_marker_format_rolls_back_previous_moves() {
        let (home, dir) = fixture();
        fs::write(dir.join(format!("{CHILD}.lock")), b"unexpected data").unwrap();
        {
            let mut action = Parked::default();
            assert!(action.prepare(home.path(), &[PARENT, CHILD]).is_err());
        }
        assert!(dir.join(format!("{PARENT}.lock")).is_file());
        assert_eq!(
            fs::read(dir.join(format!("{CHILD}.lock"))).unwrap(),
            b"unexpected data"
        );
    }

    #[test]
    fn archive_without_writer_never_creates_a_lock_directory() {
        let home = tempfile::tempdir().unwrap();
        let mut action = Parked::default();
        action.prepare(home.path(), &[PARENT]).unwrap();
        assert!(action.0.is_empty());
        assert!(!home.path().join("thread-writer-locks").exists());
    }
}
