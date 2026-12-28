//! `robsidian://open?vault=…&file=…` の形のリンク。Obsidian の `obsidian://` も同じように読む。
//!
//! ほかのアプリや Web ページから届く値なので、できるのは「開く」と「検索する」だけ。

use crate::parse::percent_decode;

pub const SCHEMES: [&str; 2] = ["robsidian", "obsidian"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// ノートを開く。None なら vault だけ
    Open(Option<String>),
    Search(String),
    /// 受け付けない操作（`new` など）
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// vault の名前（フォルダの名前）
    pub vault: Option<String>,
    /// `path=` で指したファイルの場所（絶対パス）
    pub path: Option<String>,
    pub action: Action,
}

pub fn is_link(s: &str) -> bool {
    split_scheme(s).is_some()
}

fn split_scheme(s: &str) -> Option<&str> {
    let (scheme, rest) = s.split_once("://")?;
    let known = SCHEMES.iter().any(|k| scheme.eq_ignore_ascii_case(k));
    known.then_some(rest)
}

pub fn parse(s: &str) -> Option<Link> {
    let rest = split_scheme(s.trim())?;
    let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
    // ブラウザは `robsidian://open/?…` のように `/` を足すことがある
    let action = percent_decode(action.trim_end_matches('/'));
    let get = |name: &str| {
        query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| percent_decode(v))
            .filter(|v| !v.is_empty())
    };
    // `obsidian://vault/名前/ノート` という短い形
    if let Some(rest) = action.strip_prefix("vault/") {
        let (vault, file) = rest.split_once('/').unwrap_or((rest, ""));
        return Some(Link {
            vault: Some(vault.to_string()),
            path: None,
            action: Action::Open((!file.is_empty()).then(|| file.to_string())),
        });
    }
    Some(Link {
        vault: get("vault"),
        path: get("path"),
        action: match action.to_ascii_lowercase().as_str() {
            "open" | "" => Action::Open(get("file")),
            "search" => Action::Search(get("query").unwrap_or_default()),
            other => Action::Other(other.to_string()),
        },
    })
}

/// ノートを開くリンクを作る
pub fn to_note(vault: &str, note: &str) -> String {
    let note = note.strip_suffix(".md").unwrap_or(note);
    format!(
        "robsidian://open?vault={}&file={}",
        encode(vault),
        encode(note)
    )
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_round_trip() {
        let url = to_note("私の vault", "日記/a&b=c #1.md");
        assert!(!url.contains(' ') && url.is_ascii(), "{url}");
        let link = parse(&url).unwrap();
        assert_eq!(link.vault.as_deref(), Some("私の vault"));
        assert_eq!(link.action, Action::Open(Some("日記/a&b=c #1".into())));
    }

    #[test]
    fn obsidian_forms() {
        let open = |s: &str| parse(s).map(|l| (l.vault.unwrap_or_default(), l.action));
        let file = |f: &str| Action::Open(Some(f.to_string()));
        assert_eq!(
            open("obsidian://open?vault=v&file=a%2Fb%23c"),
            Some(("v".into(), file("a/b#c")))
        );
        assert_eq!(
            open("Obsidian://vault/my%20v/a/b"),
            Some(("my v".into(), file("a/b")))
        );
        assert_eq!(
            open("robsidian://open/"),
            Some((String::new(), Action::Open(None)))
        );
        assert_eq!(
            open("obsidian://search?vault=v&query=a%20b"),
            Some(("v".into(), Action::Search("a b".into())))
        );
        assert_eq!(
            open("obsidian://new?vault=v&name=x&content=y"),
            Some(("v".into(), Action::Other("new".into())))
        );
        assert_eq!(open("https://open?vault=v"), None);
        assert_eq!(open("robsidian:open"), None);
    }
}
