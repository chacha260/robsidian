//! `rob lint`: vaultの問題を `パス:行: 内容` の形で報告する。

use robsidian_core::{block, parse, unused, LinkKind, Vault};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Issue {
    pub path: String,
    /// 1始まりの行番号（ノート全体の問題は0）
    pub line: usize,
    pub level: Level,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warning,
}

/// どこからも使われていない添付ファイル（`--unused-files`）
pub fn unused_files(vault: &Vault) -> Vec<Issue> {
    let issue = |u: unused::Unused| {
        let size = unused::size_label(u.size);
        Issue {
            path: u.path,
            line: 0,
            level: Level::Warning,
            code: if u.mentioned {
                "maybe-unused-file"
            } else {
                "unused-file"
            },
            message: if u.mentioned {
                format!("リンクはありませんが、名前がどこかに書かれています（{size}）")
            } else {
                format!("どこからも使われていません（{size}）")
            },
        }
    };
    unused::find(vault).into_iter().map(issue).collect()
}

pub fn run(vault: &Vault, orphans: bool) -> Vec<Issue> {
    let mut issues = Vec::new();
    // 同じ名前のノート（名前だけのリンクがどれを指すか曖昧になる）
    let mut by_name: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for note in vault.notes() {
        by_name
            .entry(note.name.to_lowercase())
            .or_default()
            .push(&note.path);
    }
    for note in vault.notes() {
        if let Some(encoding) = note.encoding {
            issues.push(Issue {
                path: note.path.clone(),
                line: 0,
                level: Level::Warning,
                code: "not-utf8",
                message: format!(
                    "UTF-8 ではありません（{encoding} と推定）。書き換えられないので、`rob to-utf8` で変換してください"
                ),
            });
        }
        // 見出しやブロック（`^id`）を指すリンクの、その先があるか
        let mut section = |link: &parse::Link, dst: &str| {
            let Some(want) = link.heading.as_deref().filter(|h| !h.is_empty()) else {
                return;
            };
            let Some(target) = vault.note(dst) else {
                return;
            };
            let block = want.starts_with('^');
            let found = if block {
                block::section(&target.text, want).is_some()
            } else {
                block::find_heading(&target.parsed.headings, want).is_some()
            };
            if !found {
                issues.push(Issue {
                    path: note.path.clone(),
                    line: link.line + 1,
                    level: Level::Warning,
                    code: if block {
                        "missing-block"
                    } else {
                        "missing-heading"
                    },
                    message: format!(
                        "{dst} に、リンク先の{}がありません: #{want}",
                        if block { "ブロック" } else { "見出し" }
                    ),
                });
            }
        };
        for link in &note.parsed.local_links {
            section(link, &note.path);
        }
        for link in &note.parsed.links {
            if let Some(dst) = vault.resolve(&link.target, &note.path) {
                section(link, dst);
            }
        }
        for link in &note.parsed.links {
            let resolved = vault.resolve(&link.target, &note.path);
            let file = vault.resolve_file(&link.target, &note.path);
            let shown = match link.kind {
                LinkKind::Wiki if link.embed => format!("![[{}]]", link.target),
                LinkKind::Wiki => format!("[[{}]]", link.target),
                LinkKind::Markdown => format!("({})", link.target),
            };
            if resolved.is_none() && file.is_none() {
                let (code, message) = if link.embed {
                    (
                        "broken-embed",
                        format!("埋め込み先が見つかりません: {shown}"),
                    )
                } else {
                    (
                        "unresolved-link",
                        format!("リンク先が見つかりません: {shown}"),
                    )
                };
                issues.push(Issue {
                    path: note.path.clone(),
                    line: link.line + 1,
                    level: Level::Error,
                    code,
                    message,
                });
                continue;
            }
            let name_only = link.kind == LinkKind::Wiki && !link.target.contains('/');
            if let (true, Some(dst)) = (name_only, resolved) {
                let key = link.target.trim().trim_end_matches(".md").to_lowercase();
                if let Some(same) = by_name.get(&key).filter(|v| v.len() > 1) {
                    issues.push(Issue {
                        path: note.path.clone(),
                        line: link.line + 1,
                        level: Level::Warning,
                        code: "ambiguous-link",
                        message: format!(
                            "同名のノートが{}つあります。{shown} は {dst} を指します（パスで書くと確実です）",
                            same.len()
                        ),
                    });
                }
            }
        }
    }
    if orphans {
        for path in vault.orphans() {
            issues.push(Issue {
                path: path.to_string(),
                line: 0,
                level: Level::Warning,
                code: "orphan",
                message: "どのノートともリンクでつながっていません".into(),
            });
        }
    }
    issues.sort_by(|a, b| (&a.path, a.line, a.level).cmp(&(&b.path, b.line, b.level)));
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_notes_that_are_not_utf8() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.md"), b"\x93\xfa\x96\x7b\x8c\xea\n").unwrap();
        let issues = run(&Vault::open(dir.path()).unwrap(), false);
        assert_eq!(issues.len(), 1);
        assert_eq!(
            (issues[0].code, issues[0].level),
            ("not-utf8", Level::Warning)
        );
    }

    #[test]
    fn finds_problems() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("a.md", "[[b]]\n[[missing]] ![[nope.png]]\n[[dup]]"),
            ("b.md", "[ok](a.md)"),
            ("x/dup.md", ""),
            ("y/dup.md", ""),
            ("lonely.md", "alone"),
        ];
        for (p, t) in files {
            let abs = dir.path().join(p);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, t).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        let got: Vec<(String, usize, &str)> = run(&v, true)
            .into_iter()
            .map(|i| (i.path, i.line, i.code))
            .collect();
        assert_eq!(
            got,
            [
                ("a.md".into(), 2, "unresolved-link"),
                ("a.md".into(), 2, "broken-embed"),
                ("a.md".into(), 3, "ambiguous-link"),
                ("lonely.md".into(), 0, "orphan"),
                // [[dup]] は x/dup.md を指すので、y/dup.md はどこからもリンクされていない
                ("y/dup.md".into(), 0, "orphan"),
            ]
        );
    }

    #[test]
    fn finds_missing_headings_and_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.md"),
            "# 見出し\n文 ^p1\n\n[[b#ある]] [[b#無い]]\n[[b#^x1]] [[b#^x2]] [[#見出し]]\n[[#^p1]] [x](#nai) [y](b.md#my-title)",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b.md"),
            "# ある\n## My: Title\n- 項目 ^x1\n",
        )
        .unwrap();
        let got: Vec<(usize, &str)> = run(&Vault::open(dir.path()).unwrap(), false)
            .into_iter()
            .map(|i| (i.line, i.code))
            .collect();
        assert_eq!(
            got,
            [
                (4, "missing-heading"),
                (5, "missing-block"),
                (6, "missing-heading")
            ]
        );
    }
}
