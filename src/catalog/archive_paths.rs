//! A late write from a running desktop task can reset the archived rollout
//! path. Only a file witnessed before this click's CLI command may be repaired.
use super::{activity, open, state_file, Owner};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub(crate) struct Location {
    pub path: PathBuf,
    pub at: Option<i64>,
}

// Keep a handle to prevent file ID reuse. No session bytes are read.
pub(crate) struct Original {
    id: Uuid,
    db: PathBuf,
    owner: Owner,
    source: String,
    destination: PathBuf,
    file: File,
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is borrowed from an open file and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

fn plain_file(path: &Path) -> Option<File> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        options.access_mode(0);
    }
    options.open(path).ok()
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn alternate(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|e| e == "zst") {
        path.with_extension("")
    } else {
        path.with_extension("jsonl.zst")
    }
}

pub(crate) fn capture(home: &Path, ids: &[Uuid]) -> HashMap<Uuid, Original> {
    let path = state_file(home);
    capture_in(home, &path, ids)
}

fn capture_in(home: &Path, path: &Path, ids: &[Uuid]) -> HashMap<Uuid, Original> {
    let Ok(db) = open(path, 250) else {
        return HashMap::new();
    };
    let Ok(root) = home.canonicalize() else {
        return HashMap::new();
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT rollout_path,creator_account_id,creator_user_id FROM threads
         WHERE id=?1 AND archived=0 AND archived_at IS NULL",
    ) else {
        return HashMap::new();
    };
    ids.iter()
        .filter_map(|&id| {
            let (source, owner): (String, Owner) = stmt
                .query_row([id.to_string()], |r| {
                    Ok((r.get(0)?, [r.get(1)?, r.get(2)?]))
                })
                .ok()?;
            let prior = Path::new(&source);
            if !prior.is_absolute()
                || !prior
                    .canonicalize()
                    .ok()?
                    .starts_with(root.join("sessions"))
            {
                return None;
            }
            activity::history_id(&id.to_string(), Some(&source))?;
            let destination = home.join("archived_sessions").join(prior.file_name()?);
            if !missing(&destination) || !missing(&alternate(&destination)) {
                return None;
            }
            let file = plain_file(prior)?;
            Some((
                id,
                Original {
                    id,
                    db: path.to_owned(),
                    owner,
                    source,
                    destination,
                    file,
                },
            ))
        })
        .collect()
}

impl Original {
    // Caller also checks that archived_at has not changed since the command.
    // A single compare-and-set can only change this row's old path. Never
    // set archived, rewrite messages, select a different rollout or create a DB.
    pub(crate) fn correct(&self, location: &Location) -> Option<()> {
        let at = location.at?;
        let old = Path::new(&self.source);
        if location.path.as_os_str() != old.as_os_str()
            || !missing(old)
            || !missing(&alternate(old))
        {
            return None;
        }
        let dest = &self.destination;
        let expected = dest
            .parent()?
            .parent()?
            .canonicalize()
            .ok()?
            .join("archived_sessions")
            .join(dest.file_name()?);
        if dest.canonicalize().ok()? != expected || !missing(&alternate(dest)) {
            return None;
        }
        let moved = plain_file(dest)?;
        let file_id = identity(&self.file).ok()?;
        if file_id.1 == 0 || identity(&moved).ok()? != file_id {
            return None;
        }
        let mut db = Connection::open_with_flags(
            &self.db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .ok()?;
        db.busy_timeout(Duration::from_millis(250)).ok()?;
        db.pragma_update(None, "trusted_schema", false).ok()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .ok()?;
        if !missing(old)
            || !missing(&alternate(old))
            || !missing(&alternate(dest))
            || dest.canonicalize().ok()? != expected
            || identity(&plain_file(dest)?).ok()? != file_id
        {
            return None;
        }
        let rows = tx
            .execute(
                "UPDATE threads SET rollout_path=?1 WHERE id=?2 AND archived=1 AND archived_at=?3
                AND rollout_path=?4 AND creator_account_id=?5 AND creator_user_id=?6",
                params![
                    dest.to_str()?,
                    self.id.to_string(),
                    at,
                    self.source,
                    self.owner[0],
                    self.owner[1]
                ],
            )
            .ok()?;
        if rows != 1 {
            return None;
        }
        tx.commit().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Connection, Original, Location) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let index = home.join("state_5.sqlite");
        let db = Connection::open(&index).unwrap();
        db.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY,creator_account_id TEXT,creator_user_id TEXT,
             archived INTEGER, archived_at INTEGER, rollout_path TEXT, title TEXT);",
        )
        .unwrap();
        let id = Uuid::from_u128(12);
        let source = home
            .join("sessions")
            .join(format!("rollout-2026-01-01T13-00-00-{id}.jsonl"));
        fs::create_dir(home.join("sessions")).unwrap();
        fs::create_dir(home.join("archived_sessions")).unwrap();
        fs::write(&source, b"synthetic").unwrap();
        db.execute(
            "INSERT INTO threads VALUES(?1,'account','user',0,NULL,?2,'title')",
            params![id.to_string(), source.to_str()],
        )
        .unwrap();
        let original = capture_in(home, &index, &[id]).remove(&id).unwrap();
        fs::rename(&source, &original.destination).unwrap();
        db.execute("UPDATE threads SET archived=1, archived_at=42", [])
            .unwrap();
        (
            temp,
            db,
            original,
            Location {
                path: source,
                at: Some(42),
            },
        )
    }

    #[test]
    fn only_corrects_a_matching_archive_path_without_changing_content() {
        let (_temp, db, original, stale) = fixture();
        assert!(original.correct(&stale).is_some());
        assert!(original.correct(&stale).is_none());
        let ok:bool=db.query_row("SELECT rollout_path=?1 AND archived=1 AND archived_at=42 AND title='title' FROM threads",
            [original.destination.to_str()],|r|r.get(0)).unwrap();
        assert!(ok);
        assert_eq!(fs::read(&original.destination).unwrap(), b"synthetic");
    }

    #[test]
    fn skips_undo_owner_change_rearchive_or_a_new_selected_rollout() {
        for change in [
            "archived=0",
            "creator_account_id='other'",
            "creator_user_id='other'",
            "archived_at=43",
            "rollout_path='different'",
        ] {
            let (_temp, db, original, stale) = fixture();
            db.execute(&format!("UPDATE threads SET {change}"), [])
                .unwrap();
            assert!(original.correct(&stale).is_none(), "{change}");
        }
    }

    #[test]
    fn refuses_an_existing_source_or_unrelated_file_at_the_destination() {
        let (_temp, _db, original, stale) = fixture();
        fs::write(&stale.path, b"new").unwrap();
        assert!(original.correct(&stale).is_none());
        fs::rename(&stale.path, alternate(&stale.path)).unwrap();
        assert!(original.correct(&stale).is_none());
        fs::remove_file(alternate(&stale.path)).unwrap();
        fs::rename(
            &original.destination,
            original.destination.with_extension("moved"),
        )
        .unwrap();
        fs::write(&original.destination, b"synthetic").unwrap();
        assert!(original.correct(&stale).is_none());
    }
}
