//! Only fetch the platform asset from an explicit, newer stable release.
//! Neither paths on this device nor launch arguments come from GitHub.
use super::{asset_url, client, stable, Release, CURRENT};
use reqwest::{blocking::Response, header::LOCATION, Url};
use std::time::Duration;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{wait_for_previous, ImageId, Staged};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{ImageId, Staged};
#[cfg(any(test, target_os = "macos"))]
mod package;

const LIMIT: u64 = 96 * 1024 * 1024;
const INVALID: &str = "更新包校验失败，未安装。";
const NETWORK: &str = "下载失败，请检查网络后重试。";
const ACCESS: &str = "无法更新当前位置，请检查文件夹写入权限或手动安装。";
const CHANGED: &str = "磁盘上的分栏程序已更换，请退出后重新打开。";
const ROLLBACK: &str = "新版本启动失败，已恢复旧版。";
const RECOVER: &str = "未能自动恢复。请检查程序目录内 CodexPanes-backup- 开头的备份文件夹。";

fn release_digest(release: &Release) -> Result<&str, &'static str> {
    if stable(&format!("v{}", release.version)).as_ref() != Some(&release.version)
        || release.version <= semver::Version::parse(CURRENT).map_err(|_| INVALID)?
    {
        return Err(INVALID);
    }
    release.digest.as_deref().ok_or(INVALID)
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

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::{self, Read};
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
        println!("verified platform asset v{}, {size} bytes", release.version);
    }
}
