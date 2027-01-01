//! Optional per-user logon launch. Only an explicit settings action calls
//! set_enabled. The normal --follow process owns the visible tray control.
#![cfg(windows)]

use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    },
};

const RUN: *const u16 = windows_sys::w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: *const u16 = windows_sys::w!("CodexPanes");
const LIMIT: usize = 260;
const CONFLICT: &str = "已有其他程序或另一份分栏使用 CodexPanes 启动项，已保留原设置。";
const INVALID_PATH: &str = "请从本机磁盘上的分栏程序设置开机启动。";

// Never resolve a startup executable through PATH, a working directory, a
// registry string, or a command interpreter. Keep the terminating UTF-16 NUL.
fn command(path: &Path) -> Result<Vec<u16>, String> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(INVALID_PATH.into());
    };
    if !path.is_absolute()
        || !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(INVALID_PATH.into());
    }
    let text = path.to_str().ok_or(INVALID_PATH)?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    if !text.to_ascii_lowercase().ends_with(".exe")
        || text.chars().any(|c| c.is_control() || c == '"')
    {
        return Err(INVALID_PATH.into());
    }
    let encoded: Vec<_> = format!("\"{text}\" --follow\0").encode_utf16().collect();
    if encoded.len() > LIMIT {
        return Err("程序路径过长，请将分栏移到较短的本机路径后再开启。".into());
    }
    Ok(encoded)
}

fn current_command() -> Result<Vec<u16>, String> {
    command(&std::env::current_exe().map_err(|_| INVALID_PATH)?)
}

fn owned(kind: u32, value: &[u16], expected: &[u16]) -> bool {
    // Include the exact arguments, length and terminator in the comparison.
    // A same-named executable in a different installation is not ours.
    kind == REG_SZ && value == expected
}

// Only an explicit enable may replace a missing copy. Match the entire
// command we generate, including Windows' numbered download names. A missing
// drive, inaccessible directory or any existing file is still a conflict.
fn stale_copy(kind: u32, value: &[u16]) -> bool {
    if kind != REG_SZ {
        return false;
    }
    let Ok(text) = String::from_utf16(value) else {
        return false;
    };
    let Some(raw) = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix("\" --follow\0"))
    else {
        return false;
    };
    let path = Path::new(raw);
    if !command(path).is_ok_and(|c| c == value) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let numbered = name
        .strip_prefix("codexpanes (")
        .and_then(|s| s.strip_suffix(").exe"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    (name == "codexpanes.exe" || numbered)
        && path.parent().is_some_and(Path::is_dir)
        && path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

struct RunKey(HKEY);

impl Drop for RunKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl RunKey {
    fn open(change: Option<bool>) -> Result<Option<Self>, String> {
        let mut handle = null_mut();
        let access = KEY_QUERY_VALUE | if change.is_some() { KEY_SET_VALUE } else { 0 };
        // A read or disable request must never create a registry key.
        let status = unsafe {
            if change == Some(true) {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN,
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    access,
                    null(),
                    &mut handle,
                    null_mut(),
                )
            } else {
                RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, access, &mut handle)
            }
        };
        match status {
            ERROR_SUCCESS => Ok(Some(Self(handle))),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND if change != Some(true) => Ok(None),
            _ => Err(format!("无法访问当前用户的启动项（Windows {status}）。")),
        }
    }

    fn registered(&self, expected: &[u16], enabling: bool) -> Result<bool, String> {
        let mut value = [0u16; LIMIT];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        let mut kind = 0;
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                NAME,
                null(),
                &mut kind,
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(false),
            ERROR_SUCCESS
                if bytes as usize == std::mem::size_of_val(expected)
                    && owned(kind, &value[..expected.len()], expected) =>
            {
                Ok(true)
            }
            ERROR_SUCCESS
                if enabling && bytes % 2 == 0 && stale_copy(kind, &value[..bytes as usize / 2]) =>
            {
                Ok(false)
            }
            ERROR_SUCCESS | ERROR_MORE_DATA => Err(CONFLICT.into()),
            _ => Err(format!("无法读取分栏启动项（Windows {status}）。")),
        }
    }
}

/// Reports only this installation's Run entry. Windows can still suppress it
/// via Startup Apps or organizational policy, which we deliberately leave alone.
pub fn enabled() -> bool {
    let Ok(Some(key)) = RunKey::open(None) else {
        return false;
    };
    let Ok(expected) = current_command() else {
        return false;
    };
    key.registered(&expected, false).unwrap_or(false)
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let expected = current_command()?;
    let Some(key) = RunKey::open(Some(enable))? else {
        return Ok(());
    };
    if key.registered(&expected, enable)? == enable {
        return Ok(());
    }
    let status = unsafe {
        if enable {
            RegSetValueExW(
                key.0,
                NAME,
                0,
                REG_SZ,
                expected.as_ptr().cast(),
                std::mem::size_of_val(expected.as_slice()) as u32,
            )
        } else {
            RegDeleteValueW(key.0, NAME)
        }
    };
    if status == ERROR_SUCCESS || (!enable && status == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(format!("无法更改分栏启动项（Windows {status}）。"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_unicode_and_terminator() {
        let value = command(Path::new(r"C:\示例 软件\CodexPanes.exe")).unwrap();
        assert_eq!(
            String::from_utf16(&value).unwrap(),
            "\"C:\\示例 软件\\CodexPanes.exe\" --follow\0"
        );
        assert_eq!(
            value,
            command(Path::new(r"\\?\C:\示例 软件\CodexPanes.exe")).unwrap()
        );
    }

    #[test]
    fn reject_untrusted_or_truncated_commands() {
        for invalid in [
            r"CodexPanes.exe",
            r"C:CodexPanes.exe",
            r"\\example\share\CodexPanes.exe",
            r"C:\app\..\CodexPanes.exe",
            r#"C:\app"bad.exe"#,
            r"C:\program.cmd",
        ] {
            assert!(command(Path::new(invalid)).is_err());
        }
        let long = format!(r"C:\{}\CodexPanes.exe", "x".repeat(LIMIT));
        assert!(command(Path::new(&long)).is_err());
    }

    #[test]
    fn replace_only_a_missing_known_copy_in_an_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["CodexPanes.exe", "CodexPanes (1).exe"] {
            let path = dir.path().join(name);
            let value = command(&path).unwrap();
            assert!(stale_copy(REG_SZ, &value));
            assert!(!stale_copy(0, &value));
            assert!(!stale_copy(REG_SZ, &value[..value.len() - 1]));
            std::fs::write(path, b"existing").unwrap();
            assert!(!stale_copy(REG_SZ, &value));
        }
        for name in [
            "other.exe",
            "CodexPanes (test).exe",
            r"missing\CodexPanes.exe",
        ] {
            assert!(!stale_copy(
                REG_SZ,
                &command(&dir.path().join(name)).unwrap()
            ));
        }
    }

    #[test]
    fn unrelated_entries_are_not_owned() {
        let value = command(Path::new(r"C:\Demo\CodexPanes.exe")).unwrap();
        let other = command(Path::new(r"C:\Other\CodexPanes.exe")).unwrap();
        assert!(owned(REG_SZ, &value, &value));
        assert!(!owned(REG_SZ, &other, &value));
        assert!(!owned(0, &value, &value));
        assert!(!owned(REG_SZ, &value[..value.len() - 1], &value));
        let extra: Vec<_> = "\"C:\\Demo\\CodexPanes.exe\" --follow --extra\0"
            .encode_utf16()
            .collect();
        assert!(!owned(REG_SZ, &extra, &value));
    }
}
