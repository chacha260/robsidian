//! 新しい版が出ているかを GitHub Releases で確かめる。入れ替えはしない。

use crate::plugin_catalog::fetch;
use anyhow::{bail, Context, Result};
use serde::Deserialize;

const LATEST: &str = "https://api.github.com/repos/chacha260/robsidian/releases/latest";
const PAGE: &str = "https://github.com/chacha260/robsidian/releases/tag/";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// `v1.2.3` か `1.2.3`
fn version(tag: &str) -> Option<[u32; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut next = || parts.next()?.parse().ok();
    let v = [next()?, next()?, next()?];
    parts.next().is_none().then_some(v)
}

/// `tag` が `current` より新しいか。読めない形なら false
pub fn is_newer(tag: &str, current: &str) -> bool {
    matches!((version(tag), version(current)), (Some(a), Some(b)) if a > b)
}

/// 版のページの URL
pub fn page(tag: &str) -> String {
    format!("{PAGE}{tag}")
}

/// 応答から、今の OS のファイルがある最新の版のタグを読む。ほかの OS の分だけが先に出ていれば None
fn read(json: &[u8], os: &str) -> Result<Option<String>> {
    let release: Release = serde_json::from_slice(json).context("版の情報を読めません")?;
    if version(&release.tag_name).is_none() {
        bail!("知らない版の書き方です");
    }
    let ready = release.assets.iter().any(|a| a.name.contains(os));
    Ok(ready.then_some(release.tag_name))
}

/// 公開されている最新の版のタグ。`curl` で問い合わせるので、別のスレッドで呼ぶ
pub fn latest() -> Result<Option<String>> {
    read(&fetch(LATEST)?, std::env::consts::OS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        assert!(is_newer("v0.2.10", "0.2.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        for old in ["v0.2.9", "v0.2.8", "v0.1.99", "v0.3", "v0.3.0-beta", "../x"] {
            assert!(!is_newer(old, "0.2.9"), "{old}");
        }
    }

    #[test]
    fn waits_for_the_file_of_this_os() {
        let json = br#"{"tag_name":"v0.2.20","assets":[{"name":"robsidian-v0.2.20-linux-x86_64.tar.gz"}]}"#;
        assert_eq!(read(json, "linux").unwrap().as_deref(), Some("v0.2.20"));
        assert_eq!(read(json, "macos").unwrap(), None);
        assert!(read(b"{}", "linux").is_err());
        assert!(read(br#"{"tag_name":"v1.0.0/../x"}"#, "linux").is_err());
    }
}
