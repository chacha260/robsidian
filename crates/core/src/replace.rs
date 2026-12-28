//! 本文の検索と置換。ノート内の検索バーと、vault 全体の置換の両方で使う。

use crate::vault::{Rewritten, Vault};
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use std::ops::Range;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Query {
    pub text: String,
    /// 大文字小文字を区別する
    pub case: bool,
    /// 正規表現として扱う（置換文字列では `$1` などが使える）
    pub regex: bool,
}

/// 置き換える所1つ: 本文の範囲と、置き換えた後の文字
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    pub range: Range<usize>,
    /// 0始まりの行番号
    pub line: usize,
    pub with: String,
}

impl Query {
    fn compile(&self) -> Result<Option<Regex>, String> {
        if self.text.is_empty() {
            return Ok(None);
        }
        let pattern = if self.regex {
            self.text.clone()
        } else {
            regex::escape(&self.text)
        };
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.case)
            .multi_line(true)
            .build()
            .map(Some)
            .map_err(|e| e.to_string())
    }

    /// すべての一致（空文字に一致するものは除く）。正規表現の誤りはErr。
    pub fn find_all(&self, text: &str) -> Result<Vec<Range<usize>>, String> {
        let Some(re) = self.compile()? else {
            return Ok(Vec::new());
        };
        Ok(re
            .find_iter(text)
            .filter(|m| !m.is_empty())
            .map(|m| m.range())
            .collect())
    }

    /// すべての一致と、置き換えた後の文字（正規表現なら `$1` などを展開する）
    fn hits(&self, re: &Regex, text: &str, with: &str) -> Vec<Hit> {
        let (mut line, mut at) = (0, 0);
        let mut out = Vec::new();
        for caps in re.captures_iter(text) {
            let range = caps.get_match().range();
            if range.is_empty() {
                continue;
            }
            line += text[at..range.start].matches('\n').count();
            at = range.start;
            let mut rep = String::new();
            if self.regex {
                caps.expand(with, &mut rep);
            } else {
                rep.push_str(with);
            }
            out.push(Hit {
                range,
                line,
                with: rep,
            });
        }
        out
    }

    /// `range` の一致を置き換えた文字列（正規表現なら `$1` などを展開する）。
    pub fn replacement_for(&self, text: &str, range: Range<usize>, with: &str) -> String {
        if !self.regex {
            return with.to_string();
        }
        // 前後の文字を見る書き方（`\b` や `^`）もあるので、一致した所だけを切り出さずに調べる
        let caps = self.compile().ok().flatten().and_then(|re| {
            re.captures_at(text, range.start)
                .filter(|c| c.get_match().range() == range)
                .map(|c| {
                    let mut out = String::new();
                    c.expand(with, &mut out);
                    out
                })
        });
        caps.unwrap_or_else(|| with.to_string())
    }

    /// すべて置き換えた本文と、置き換えた件数。
    pub fn replace_all(&self, text: &str, with: &str) -> Result<(String, usize), String> {
        let Some(re) = self.compile()? else {
            return Ok((text.to_string(), 0));
        };
        let hits = self.hits(&re, text, with);
        Ok((apply(text, hits.iter()), hits.len()))
    }
}

/// 位置の順に並んだ `hits` を置き換えた本文
fn apply<'a>(text: &str, hits: impl Iterator<Item = &'a Hit>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for h in hits {
        out.push_str(&text[at..h.range.start]);
        out.push_str(&h.with);
        at = h.range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// 1つのノートで置き換える所
#[derive(Debug, Clone)]
pub struct NotePlan {
    pub path: String,
    /// 調べたときの本文。書くときにこれと違っていれば、そのノートは飛ばす
    pub text: String,
    pub hits: Vec<Hit>,
}

/// 書き換え1つ分。`old` と `new` を入れ替えれば、元に戻す書き換えになる
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old: String,
    pub new: String,
}

impl Change {
    pub fn reversed(self) -> Self {
        Self {
            path: self.path,
            old: self.new,
            new: self.old,
        }
    }
}

impl NotePlan {
    /// `keep` が真の所だけを置き換える。変わる所が無ければ None
    pub fn change(&self, keep: impl Fn(&Hit) -> bool) -> Option<Change> {
        let new = apply(&self.text, self.hits.iter().filter(|h| keep(h)));
        (new != self.text).then(|| Change {
            path: self.path.clone(),
            old: self.text.clone(),
            new,
        })
    }

    /// その一致のある行（複数の行にまたがるなら、そのすべて）の、一致の前と後ろ
    pub fn around(&self, hit: &Hit) -> (&str, &str) {
        let start = self.text[..hit.range.start]
            .rfind('\n')
            .map_or(0, |i| i + 1);
        let end = self.text[hit.range.end..]
            .find('\n')
            .map_or(self.text.len(), |i| hit.range.end + i);
        (
            &self.text[start..hit.range.start],
            self.text[hit.range.end..end].trim_end_matches('\r'),
        )
    }
}

/// vault のノートから、置き換える所を探す（パスの順）。`folder` が空でなければ、その下だけ。
/// 置き換えても変わらない所は含めない
pub fn plan(
    vault: &Vault,
    query: &Query,
    with: &str,
    folder: &str,
) -> Result<Vec<NotePlan>, String> {
    let Some(re) = query.compile()? else {
        return Ok(Vec::new());
    };
    let folder = folder.trim().trim_matches('/');
    let prefix = match folder {
        "" => String::new(),
        dir => format!("{dir}/"),
    };
    let notes: Vec<_> = vault
        .notes()
        .filter(|n| n.path.starts_with(&prefix))
        .collect();
    let mut out: Vec<NotePlan> = notes
        .par_iter()
        .filter_map(|n| {
            let mut hits = query.hits(&re, &n.text, with);
            hits.retain(|h| n.text[h.range.clone()] != h.with);
            (!hits.is_empty()).then(|| NotePlan {
                path: n.path.clone(),
                text: n.text.clone(),
                hits,
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// 書き換えをまとめて行う。ディスクの内容が `old` と違うノートは飛ばす。
/// 書けた分（元に戻すのに使う）と、結果を返す
pub fn write(vault: &mut Vault, changes: Vec<Change>) -> (Vec<Change>, Rewritten) {
    let mut done = Vec::new();
    let mut out = Rewritten::default();
    for c in changes {
        match vault.write_note_if(&c.path, &c.new, &c.old) {
            Ok(()) => {
                out.updated.push(c.path.clone());
                done.push(c);
            }
            Err(e) => out.skipped.push((c.path, format!("{e:#}"))),
        }
    }
    (done, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str, case: bool, regex: bool) -> Query {
        Query {
            text: text.into(),
            case,
            regex,
        }
    }

    #[test]
    fn finding() {
        let text = "Rust rust RUST 日本語 rust.";
        assert_eq!(q("rust", false, false).find_all(text).unwrap().len(), 4);
        assert_eq!(
            q("rust", true, false).find_all(text).unwrap(),
            [5..9, 25..29]
        );
        assert_eq!(
            q("日本", false, false).find_all(text).unwrap(),
            vec![15..21]
        );
        // 正規表現の記号は、正規表現モードでなければ文字として探す
        assert_eq!(
            q("rust.", false, false).find_all(text).unwrap(),
            vec![25..30]
        );
        assert_eq!(
            q(r"r\w+", true, true).find_all(text).unwrap(),
            [5..9, 25..29]
        );
        assert!(q("(", false, true).find_all(text).is_err());
        assert!(q("", false, false).find_all(text).unwrap().is_empty());
        // 空文字に一致するパターンは数えない
        assert!(q("x*", false, true).find_all("abc").unwrap().is_empty());
        assert_eq!(q("^- ", false, true).find_all("- a\n- b").unwrap().len(), 2);
    }

    #[test]
    fn replacing() {
        let text = "Rust rust";
        let (out, n) = q("rust", false, false).replace_all(text, "Go").unwrap();
        assert_eq!((out.as_str(), n), ("Go Go", 2));
        let re = q(r"(\w)(\w+)", true, true);
        assert_eq!(re.replace_all("ab cd", "$2$1").unwrap().0, "ba dc");
        assert_eq!(re.replacement_for("ab cd", 3..5, "<$1>"), "<c>");
        // 前後の文字を見る書き方でも、1つずつの置換とまとめての置換が同じになる
        let edge = q(r"\bcat\b", true, true);
        assert_eq!(
            edge.replace_all("cat concat", "<$0>").unwrap().0,
            "<cat> concat"
        );
        assert_eq!(edge.replacement_for("a cat", 2..5, "<$0>"), "<cat>");
        // 通常モードでは $ はそのまま
        assert_eq!(q("a", false, false).replace_all("a", "$1").unwrap().0, "$1");
    }

    #[test]
    fn whole_vault() {
        let dir = tempfile::tempdir().unwrap();
        let write_file = |p: &str, t: &str| {
            let abs = dir.path().join(p);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, t).unwrap();
        };
        write_file("a.md", "一\nfoo と Foo\r\nfoo");
        write_file("dir/b.md", "foo");
        write_file("dirx.md", "foo");
        write_file("c.md", "bar");
        let read = |p: &str| std::fs::read_to_string(dir.path().join(p)).unwrap();
        let mut v = Vault::open(dir.path()).unwrap();
        let query = q("foo", false, false);
        let plans = plan(&v, &query, "bar", "").unwrap();
        let paths: Vec<_> = plans.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, ["a.md", "dir/b.md", "dirx.md"]);
        assert_eq!(
            plans[0].hits.iter().map(|h| h.line).collect::<Vec<_>>(),
            [1, 1, 2]
        );
        assert_eq!(plans[0].around(&plans[0].hits[1]), ("foo と ", ""));
        // フォルダの指定は、名前の途中には一致しない
        assert_eq!(plan(&v, &query, "bar", "/dir/").unwrap().len(), 1);
        // 変わらない所は数えない
        assert!(plan(&v, &q("bar", true, false), "bar", "")
            .unwrap()
            .is_empty());
        assert!(plan(&v, &q("(", false, true), "", "").is_err());
        assert!(plan(&v, &q("", false, false), "x", "").unwrap().is_empty());

        // 1件を外し、直前に外で変わったノートと消えたノートは飛ばす
        let skip = plans[0].hits[1].range.start;
        let changes: Vec<_> = plans
            .iter()
            .filter_map(|p| p.change(|h| p.path != "a.md" || h.range.start != skip))
            .collect();
        write_file("dir/b.md", "foo 追記");
        std::fs::remove_file(dir.path().join("dirx.md")).unwrap();
        let (done, out) = write(&mut v, changes);
        assert_eq!(out.updated, ["a.md"]);
        assert_eq!(out.skipped.len(), 2);
        assert_eq!(read("a.md"), "一\nbar と Foo\r\nbar");
        assert_eq!(read("dir/b.md"), "foo 追記");
        assert!(!dir.path().join("dirx.md").exists());
        assert_eq!(v.note("a.md").unwrap().text, read("a.md"));

        // まとめて元に戻す。その後で編集したノートは戻さない
        let back: Vec<_> = done.into_iter().map(Change::reversed).collect();
        let (_, out) = write(&mut v, back.clone());
        assert_eq!(out.updated, ["a.md"]);
        assert_eq!(read("a.md"), "一\nfoo と Foo\r\nfoo");
        write_file("a.md", "編集");
        assert_eq!(write(&mut v, back).1.skipped.len(), 1);
        assert_eq!(read("a.md"), "編集");
    }
}
