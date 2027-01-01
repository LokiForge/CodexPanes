//! The release ZIP is produced by macOS/build.sh. Extract only known bundle
//! files into a fresh, private staging directory, never into the live app.
use std::{
    fs::{self, File},
    io::{self, Cursor, Read},
    path::Path,
};
use zip::ZipArchive;

const INVALID: &str = "Mac 更新包的内容或架构不正确，未安装。";
const WRITE: &str = "无法写入 Mac 更新文件，请检查磁盘空间和目录权限。";
const PREFIX: &str = "CodexPanes/CodexPanes.app/";
const EXECUTABLE: &str = "Contents/MacOS/CodexPanes";
const FILES: [&str; 4] = [
    EXECUTABLE,
    "Contents/Info.plist",
    "Contents/Resources/AppIcon.icns",
    "Contents/_CodeSignature/CodeResources",
];
const LIMIT: u64 = 128 * 1024 * 1024;

pub(super) fn unpack(bytes: &[u8], output: &Path) -> Result<(), &'static str> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| INVALID)?;
    if archive.len() > 11 || archive.has_duplicate_names() {
        return Err(INVALID);
    }
    archive.validate_header_consistency().map_err(|_| INVALID)?;
    fs::create_dir(output).map_err(|_| WRITE)?;
    let mut remaining = LIMIT;
    let mut extracted = 0;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|_| INVALID)?;
        let name = std::str::from_utf8(entry.name_raw()).map_err(|_| INVALID)?;
        let kind = entry.unix_mode().unwrap_or_default() & 0o170000;
        let size = entry.size();
        if entry.is_dir() {
            if size != 0
                || !matches!(kind, 0 | 0o040000)
                || !(name == "CodexPanes/"
                    || name
                        .strip_prefix(PREFIX)
                        .is_some_and(|dir| FILES.iter().any(|f| f.starts_with(dir))))
            {
                return Err(INVALID);
            }
            continue;
        }
        if !entry.is_file() || !matches!(kind, 0 | 0o100000) || size > remaining {
            return Err(INVALID);
        }
        remaining -= size;
        if name == "CodexPanes/README.md" {
            continue;
        }
        // Construct destinations exclusively from constants. Do not interpret
        // ZIP paths as native paths or restore archived permission bits.
        let relative = name.strip_prefix(PREFIX).ok_or(INVALID)?;
        let file = FILES.into_iter().find(|&f| f == relative).ok_or(INVALID)?;
        let path = output.join(file);
        fs::create_dir_all(path.parent().ok_or(INVALID)?).map_err(|_| WRITE)?;
        let mut dest = File::create_new(&path).map_err(|_| WRITE)?;
        if size == 0 || io::copy(&mut entry.take(size + 1), &mut dest).map_err(|_| INVALID)? != size
        {
            return Err(INVALID);
        }
        dest.sync_all().map_err(|_| WRITE)?;
        extracted += 1;
    }
    if extracted != FILES.len() {
        return Err(INVALID);
    }

    // Thin, little-endian MH_MAGIC_64 / CPU_TYPE_ARM64 / MH_EXECUTE.
    let executable = output.join(EXECUTABLE);
    let mut header = [0u8; 32];
    File::open(&executable)
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|_| INVALID)?;
    if header[..8] != [0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1] || header[12..16] != [2, 0, 0, 0] {
        return Err(INVALID);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).map_err(|_| WRITE)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn fixture(cpu: u8, count: usize, extra: Option<&str>) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default();
        z.add_directory(PREFIX, opts).unwrap();
        for name in &FILES[..count] {
            z.start_file(format!("{PREFIX}{name}"), opts).unwrap();
            let mut header = [0u8; 32];
            header[..8].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 1]);
            header[12] = 2;
            z.write_all(&header).unwrap();
        }
        if let Some(extra) = extra {
            if extra == "link" {
                z.add_symlink(format!("{PREFIX}{}", FILES[count]), "../target", opts)
                    .unwrap();
            } else {
                z.start_file(extra, opts).unwrap();
                z.write_all(b"text").unwrap();
            }
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn stages_only_the_expected_bundle_once() {
        let home = tempfile::tempdir().unwrap();
        let output = home.path().join("CodexPanes.app");
        let zip = fixture(12, 4, Some("CodexPanes/README.md"));
        unpack(&zip, &output).unwrap();
        assert!(FILES.iter().all(|f| output.join(f).is_file()));
        assert!(!output.join("README.md").exists());
        assert!(unpack(&zip, &output).is_err());
    }

    #[test]
    fn rejects_traversal_symlinks_unexpected_files_incomplete_bundles_and_intel() {
        for zip in [
            fixture(12, 4, Some("../outside")),
            fixture(12, 3, Some("link")),
            fixture(12, 4, Some("CodexPanes/CodexPanes.app/Contents/unknown")),
            fixture(12, 3, None),
            fixture(7, 4, None),
        ] {
            let home = tempfile::tempdir().unwrap();
            assert!(unpack(&zip, &home.path().join("CodexPanes.app")).is_err());
            assert!(!home.path().join("outside").exists());
        }
    }

    #[test]
    #[ignore = "requires a local release ZIP; the extracted app is never launched"]
    fn check_mac_package() {
        let bytes = fs::read(std::env::var_os("PANES_TEST_MAC_PACKAGE").unwrap()).unwrap();
        let home = tempfile::tempdir().unwrap();
        unpack(&bytes, &home.path().join("CodexPanes.app")).unwrap();
    }
}
