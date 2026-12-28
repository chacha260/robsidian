//! どこからも使われていない添付ファイルを探す。
//!
//! 見落とすと、使っているファイルを捨てることになる。そこで、リンクや埋め込みとして読めなくても、
//! 名前がどこかに書かれているもの（HTML の `<img>`、プラグインの設定など）は「使っているかもしれない」に分ける。

use crate::props::{self, Value};
use crate::vault::file_name;
use crate::{canvas, parse, Vault};
use aho_corasick::AhoCorasick;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use unicode_normalization::UnicodeNormalization as _;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unused {
    pub path: String,
    /// 大きさ（バイト）
    pub size: u64,
    /// 名前がどこかに書かれている（使っているかもしれない）
    pub mentioned: bool,
}

/// 名前を探すファイルの種類。これら自身は、添付ファイルとは数えない（`.canvas` と `.base`）か、
/// ほかのファイルを使うことがある
const TEXT: [&str; 9] = [
    "canvas", "base", "css", "html", "htm", "json", "js", "svg", "txt",
];
/// これより大きなファイルは、中の名前を探さない
const MAX_TEXT: u64 = 8 << 20;

fn extension(path: &str) -> String {
    let ext = Path::new(path).extension();
    ext.map_or(String::new(), |e| e.to_string_lossy().to_lowercase())
}

/// 比べるための形。macOS のファイル名は「が」を2文字に分けて持つことがあるので、そろえる
fn fold(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

/// 使われていないファイル。使っていないと思われるものを先に、それぞれ大きい順に並べる
pub fn find(vault: &Vault) -> Vec<Unused> {
    let mut used: HashSet<&str> = HashSet::new();
    for note in vault.notes() {
        for link in &note.parsed.links {
            used.extend(vault.resolve_file(&link.target, &note.path));
        }
        // `cover: 表紙.png` や `cover: "[[表紙.png]]"`
        for prop in props::read(&note.text).unwrap_or_default() {
            let values = match prop.value {
                Value::List(items) => items,
                Value::Text(t) => vec![t],
                _ => continue,
            };
            for value in values {
                let value = value.trim().trim_start_matches('!');
                let inner = value.strip_prefix("[[").and_then(|v| v.strip_suffix("]]"));
                let target = inner.unwrap_or(value);
                let target = target.split(['|', '#']).next().unwrap_or(target);
                if !target.is_empty() {
                    used.extend(vault.resolve_file(target, &note.path));
                }
            }
        }
    }

    // ノートのほかに、名前が書かれていそうなファイル
    let mut others: Vec<String> = Vec::new();
    let read = |path: &Path| -> Option<String> {
        let small = std::fs::metadata(path).ok()?.len() <= MAX_TEXT;
        let bytes = small.then(|| std::fs::read(path).ok()).flatten()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    for path in vault.files() {
        if !TEXT.contains(&extension(path).as_str()) {
            continue;
        }
        let Some(text) = read(&vault.abs(path)) else {
            continue;
        };
        if extension(path) == "canvas" {
            let nodes = canvas::parse(&text).map(|c| c.nodes).unwrap_or_default();
            for file in nodes.iter().filter_map(|n| n.file.as_deref()) {
                used.extend(vault.resolve_file(file, ""));
            }
        }
        others.push(text);
    }
    for dir in [".obsidian", ".obsidian/snippets", ".robsidian"] {
        let entries = std::fs::read_dir(vault.root().join(dir));
        for entry in entries.into_iter().flatten().flatten() {
            others.extend(read(&entry.path()).filter(|_| entry.path().is_file()));
        }
    }

    let rest: Vec<&str> = vault
        .files()
        .filter(|f| !used.contains(f) && !matches!(extension(f).as_str(), "canvas" | "base"))
        .collect();
    let names: Vec<String> = rest.iter().map(|f| fold(file_name(f))).collect();
    let mentioned: HashSet<usize> = match AhoCorasick::new(&names) {
        Ok(search) => {
            let hits = |text: &str| -> HashSet<usize> {
                let find = |text: &str| -> Vec<usize> {
                    search
                        .find_overlapping_iter(&fold(text))
                        .map(|m| m.pattern().as_usize())
                        .collect()
                };
                let mut out: HashSet<usize> = find(text).into_iter().collect();
                // `a%20b.png` のような書き方
                if text.contains('%') {
                    out.extend(find(&parse::percent_decode(text)));
                }
                out
            };
            let notes: Vec<&str> = vault.notes().map(|n| n.text.as_str()).collect();
            let texts = notes.into_par_iter().map(hits);
            let others = others.par_iter().map(|t| hits(t));
            texts.chain(others).reduce(HashSet::new, |mut a, b| {
                a.extend(b);
                a
            })
        }
        // 探せなければ、どれも「使っているかもしれない」にする
        Err(_) => (0..rest.len()).collect(),
    };
    let mut out: Vec<Unused> = rest
        .iter()
        .enumerate()
        .map(|(i, path)| Unused {
            path: path.to_string(),
            size: std::fs::metadata(vault.abs(path)).map_or(0, |m| m.len()),
            mentioned: mentioned.contains(&i),
        })
        .collect();
    out.sort_by(|a, b| (a.mentioned, b.size, &a.path).cmp(&(b.mentioned, a.size, &b.path)));
    out
}

/// ファイルの大きさを読みやすくする
pub fn size_label(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_nobody_uses() {
        let dir = tempfile::tempdir().unwrap();
        let w = |path: &str, text: &str| {
            let abs = dir.path().join(path);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, text).unwrap();
        };
        for name in [
            "埋め込み.png",
            "md link.png",
            "表紙.png",
            "並び.png",
            "canvas.png",
            "html.png",
            "コード.png",
            "decoded name.png",
            "css.png",
        ] {
            w(&format!("画像/{name}"), "1");
        }
        // 「が」を2文字に分けた名前
        w("か\u{3099}.png", "1");
        w("大.png", "12345");
        w("小.png", "1");
        w("x.base", "views: []");
        w(
            "a.md",
            "---\ncover: 表紙.png\npics:\n  - \"[[並び.png]]\"\n---\n![[埋め込み.png]] [m](画像/md%20link.png)\n<img src=\"画像/html.png\"> `コード.png` <img src=\"decoded%20name.png\"> が.png\n",
        );
        w(
            "b.canvas",
            r#"{"nodes":[{"id":"1","type":"file","file":"画像/canvas.png","x":0,"y":0,"width":1,"height":1}],"edges":[]}"#,
        );
        w(".obsidian/snippets/s.css", "url(css.png)");
        let vault = Vault::open(dir.path()).unwrap();
        let found = find(&vault);
        let list = |mentioned: bool| -> Vec<&str> {
            let some = found.iter().filter(|u| u.mentioned == mentioned);
            some.map(|u| file_name(&u.path)).collect()
        };
        assert_eq!(list(false), ["大.png", "小.png"]);
        let mut maybe = list(true);
        maybe.sort_unstable();
        assert_eq!(
            maybe,
            [
                "css.png",
                "decoded name.png",
                "html.png",
                "か\u{3099}.png",
                "コード.png"
            ]
        );
        assert_eq!(size_label(found[0].size), "5 B");
        assert_eq!(size_label(3 << 20), "3.0 MB");
    }
}
