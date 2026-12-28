//! 見出しの折りたたみ。どの見出しを畳んだかを覚え、隠す範囲（バイト位置）を求める。
//!
//! 畳むのは画面だけで、ファイルは書き換えない。見出しは行の先頭のバイト位置で覚え、本文が変わったら
//! 変わった所の前後を比べて位置を動かす（上の行を足し引きしても、見出しを書き直しても外れない）。

use crate::editor::{common_prefix, common_suffix};
use robsidian_core::parse;
use std::ops::Range;

#[derive(Default)]
pub struct Folds {
    /// 畳んだ見出しの、行の先頭と、隠している中身の範囲（先頭から順。入れ子もそのまま持つ）
    heads: Vec<(usize, Range<usize>)>,
    /// 隠す範囲。入れ子は外側にまとめてあるので、重ならない
    hidden: Vec<Range<usize>>,
    /// `heads` を求めた本文
    text: String,
    /// 畳み方が変わるたびに増える（組み直しの目印）
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Toggle,
    Close,
    Open,
    CloseAll,
    OpenAll,
}

/// 見出しごとの (行の先頭, 中身の範囲)。中身は、次の同じ深さ以上の見出しの手前まで
fn sections(text: &str) -> Vec<(usize, Range<usize>)> {
    let headings = parse::parse(text).headings;
    let mut at = 0;
    let mut lines = text.split_inclusive('\n').enumerate().map(|(n, raw)| {
        let start = at;
        at += raw.len();
        (n, start..at)
    });
    let spans: Vec<(u8, Range<usize>)> = headings
        .iter()
        .filter_map(|h| Some((h.level, lines.find(|(n, _)| *n == h.line)?.1)))
        .collect();
    spans
        .iter()
        .enumerate()
        .map(|(i, (level, span))| {
            let end = spans[i + 1..]
                .iter()
                .find(|(l, _)| l <= level)
                .map_or(text.len(), |(_, s)| s.start);
            (span.start, span.end..end)
        })
        .collect()
}

/// 中身があるか（空行だけの見出しは畳まない）
fn has_body(text: &str, body: &Range<usize>) -> bool {
    !text[body.clone()].trim().is_empty()
}

/// 見出しの行（`line` は行の先頭のバイト位置）が畳めるか。画面に出ている見出しごとに毎回呼ぶので、
/// 本文全体は見ない
pub fn foldable(text: &str, line: usize) -> bool {
    let level = |l: &str| l.trim_start().bytes().take_while(|&c| c == b'#').count();
    let mut lines = text[line..].lines();
    let Some(own) = lines.next().map(level) else {
        return false;
    };
    lines
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| match level(l) {
            0 => true,
            n => n > own || !l.trim_start()[n..].starts_with(' '),
        })
}

impl Folds {
    /// 隠す範囲（`sync` か `apply` の後の本文でのバイト位置）
    pub fn hidden(&self) -> &[Range<usize>] {
        &self.hidden
    }

    /// 見出しの行（先頭のバイト位置）を畳んでいるか
    pub fn is_closed(&self, line: usize) -> bool {
        self.heads.iter().any(|(at, _)| *at == line)
    }

    /// 本文が変わっていたら、畳んだ見出しの位置を合わせる
    pub fn sync(&mut self, text: &str) {
        if self.heads.is_empty() || self.text == text {
            return;
        }
        let (old, new) = (self.text.as_bytes(), text.as_bytes());
        let prefix = common_prefix(old, new);
        let suffix = common_suffix(old, new, old.len().min(new.len()) - prefix);
        let changed = prefix..old.len() - suffix;
        let sections = sections(text);
        let line = |t: &str, at: usize| t[at..].lines().next().unwrap_or("").to_string();
        let mut taken = Vec::new();
        for (at, body) in &self.heads {
            let own_end = body.start;
            let to = if *at >= changed.end {
                Some(at + text.len() - self.text.len())
            } else if *at <= changed.start && (own_end > changed.end || own_end <= changed.start) {
                // 見出しの行の改行が残っている: 見出しを書き直しただけ
                Some(*at)
            } else {
                let title = line(&self.text, *at);
                let same = sections
                    .iter()
                    .find(|(s, _)| line(text, *s) == title && !taken.contains(s));
                same.map(|(s, _)| *s)
            };
            taken.extend(to.filter(|to| sections.iter().any(|(s, _)| s == to)));
        }
        self.set(text, &sections, taken);
    }

    fn set(&mut self, text: &str, sections: &[(usize, Range<usize>)], heads: Vec<usize>) {
        self.heads = sections
            .iter()
            .filter(|(at, body)| heads.contains(at) && has_body(text, body))
            .cloned()
            .collect();
        self.hidden.clear();
        for (_, body) in &self.heads {
            if self.hidden.last().is_none_or(|h| h.end <= body.start) {
                self.hidden.push(body.clone());
            }
        }
        self.text.clear();
        if !self.heads.is_empty() {
            self.text.push_str(text);
        }
        self.version += 1;
    }

    /// `at` を含む見出し（または、すべて）を畳む / 開く。`at` が隠れるなら、見出しの行の終わりを返す
    pub fn apply(&mut self, text: &str, at: usize, op: Op) -> Option<usize> {
        self.sync(text);
        let sections = sections(text);
        let mut heads: Vec<usize> = self.heads.iter().map(|(at, _)| *at).collect();
        // カーソルを含む、中身のある、いちばん内側の見出し
        let here = sections
            .iter()
            .filter(|(s, body)| *s <= at && (at < body.end || body.end == text.len()))
            .filter(|(_, body)| has_body(text, body))
            .map(|(s, _)| *s)
            .next_back();
        match (op, here) {
            (Op::CloseAll, _) => heads = sections.iter().map(|(s, _)| *s).collect(),
            (Op::OpenAll, _) => heads.clear(),
            (_, None) => return None,
            (_, Some(here)) => {
                let closed = heads.contains(&here);
                heads.retain(|h| *h != here);
                if op == Op::Close || (op == Op::Toggle && !closed) {
                    heads.push(here);
                }
            }
        }
        self.set(text, &sections, heads);
        self.hiding(at).map(|r| line_end(text, r.start))
    }

    /// `at` を隠している範囲
    fn hiding(&self, at: usize) -> Option<Range<usize>> {
        let i = self.hidden.partition_point(|r| r.end <= at);
        // 本文の終わりまで隠しているときは、終わりの位置も隠れている
        let last = self.hidden.last().filter(|r| r.end == at);
        self.hidden
            .get(i)
            .or(last.filter(|_| at == self.text.len()))
            .filter(|r| r.start <= at)
            .cloned()
    }

    /// `at` が隠れていたら、見えるように開く。開いたら true
    pub fn reveal(&mut self, text: &str, at: usize) -> bool {
        self.sync(text);
        if self.hiding(at).is_none() {
            return false;
        }
        let end = text.len();
        let hides = |r: &Range<usize>| r.contains(&at) || (at == end && r.end == end);
        let heads = self.heads.iter().filter(|(_, r)| !hides(r));
        let heads = heads.map(|(h, _)| *h).collect();
        self.set(text, &sections(text), heads);
        true
    }

    /// カーソルを `from` から `to` へ動かしたら隠れた所に入るとき、代わりに置く位置。
    /// 上下の移動（`vertical`）なら次に見える行の同じ列、左右の移動ならすぐ隣の見える文字。
    /// 入らないなら None
    pub fn skip(&mut self, text: &str, from: usize, to: usize, vertical: bool) -> Option<usize> {
        self.sync(text);
        let hidden = self.hiding(to)?;
        let from = from.min(text.len());
        let line = if to < from {
            text[..hidden.start - 1].rfind('\n').map_or(0, |i| i + 1)
        } else if hidden.end < text.len() {
            hidden.end
        } else {
            // 下にはもう何も見えていない
            return Some(if self.hiding(from).is_none() {
                from
            } else {
                line_end(text, hidden.start)
            });
        };
        if !vertical {
            return Some(if to < from {
                line_end(text, hidden.start)
            } else {
                line
            });
        }
        let col = text[..from].rfind('\n').map_or(0, |i| i + 1);
        let col = text[col..from].chars().count();
        let row = text[line..].lines().next().unwrap_or("");
        Some(line + row.char_indices().nth(col).map_or(row.len(), |(i, _)| i))
    }
}

/// `next`（次の行の先頭）の前の行の終わり（改行の手前）
fn line_end(text: &str, next: usize) -> usize {
    text[..next].trim_end_matches(['\n', '\r']).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "前\n# 一\n本文1\n## 二\n本文2\n# 三\n本文3\n";

    fn at(s: &str) -> usize {
        DOC.find(s).unwrap()
    }

    fn shown(f: &Folds, text: &str) -> String {
        let mut out = text.to_string();
        for r in f.hidden().iter().rev() {
            out.replace_range(r.clone(), "");
        }
        out
    }

    #[test]
    fn folds_up_to_the_next_heading_of_the_same_level() {
        let mut f = Folds::default();
        // 中にいた見出しが畳まれ、カーソルは見出しの行の終わりへ
        let to = f.apply(DOC, at("本文1"), Op::Toggle);
        assert_eq!(to, Some(at("\n本文1")));
        assert_eq!(shown(&f, DOC), "前\n# 一\n# 三\n本文3\n");
        assert!(f.is_closed(at("# 一")));
        // 入れ子を畳んでも、外側を開けば中は畳んだまま
        f.apply(DOC, at("# 一"), Op::Toggle);
        f.apply(DOC, at("本文2"), Op::Close);
        assert_eq!(shown(&f, DOC), "前\n# 一\n本文1\n## 二\n# 三\n本文3\n");
        f.apply(DOC, at("# 一"), Op::Close);
        f.apply(DOC, at("# 一"), Op::Open);
        assert_eq!(shown(&f, DOC), "前\n# 一\n本文1\n## 二\n# 三\n本文3\n");
        f.apply(DOC, 0, Op::CloseAll);
        assert_eq!(shown(&f, DOC), "前\n# 一\n# 三\n");
        f.apply(DOC, 0, Op::OpenAll);
        assert_eq!(shown(&f, DOC), DOC);
        // 見出しより前と、中身の無い見出しは畳めない
        assert_eq!(f.apply(DOC, 0, Op::Toggle), None);
        assert!(f.hidden().is_empty());
        f.apply("# a\n\n# b\nx", 0, Op::Toggle);
        assert!(f.hidden().is_empty());
        assert!(!foldable("# a\n\n# b\nx", 0));
        assert!(foldable("# a\n\n## b\n", 0));
        assert!(foldable("# a\n#タグ", 0));
        assert!(!foldable("# a\n", 0));
    }

    #[test]
    fn folds_follow_edits() {
        let folded = || {
            let mut f = Folds::default();
            f.apply(DOC, at("# 三"), Op::Close);
            f
        };
        for (from, to, want) in [
            // 上の行を足す・消す
            (
                "前\n",
                "前\n\n後\n",
                Some("前\n\n後\n# 一\n本文1\n## 二\n本文2\n# 三\n"),
            ),
            ("本文1\n", "", Some("前\n# 一\n## 二\n本文2\n# 三\n")),
            // 見出しを書き直す
            (
                "# 三",
                "# 三四",
                Some("前\n# 一\n本文1\n## 二\n本文2\n# 三四\n"),
            ),
            (
                "# 三",
                "\n# 三",
                Some("前\n# 一\n本文1\n## 二\n本文2\n\n# 三\n"),
            ),
            // 見出しでなくなったら、開く
            ("# 三", "三", None),
            ("# 三\n", "", None),
        ] {
            let mut f = folded();
            let text = DOC.replacen(from, to, 1);
            f.sync(&text);
            assert_eq!(shown(&f, &text), want.unwrap_or(&text), "{from:?} → {to:?}");
        }
        // 離れた所が一度に変わっても、同じ見出しなら続く
        let mut f = folded();
        let text = DOC.replace("本文", "文");
        f.sync(&text);
        assert_eq!(shown(&f, &text), "前\n# 一\n文1\n## 二\n文2\n# 三\n");
        // 畳んだ見出しを行ごと消したとき、次の見出しが代わりに畳まれない
        let doc = "## a\n### b\nx\n## c\ny\n";
        let mut f = Folds::default();
        f.apply(doc, 0, Op::Close);
        let text = &doc[5..];
        f.sync(text);
        assert_eq!(shown(&f, text), text);
    }

    #[test]
    fn cursor_steps_over_hidden_lines() {
        let mut f = Folds::default();
        f.apply(DOC, at("# 一"), Op::Close);
        let title = at("# 一");
        // 見出しの2文字目から下へ → 次の見出しの2文字目
        let below = f.skip(DOC, title + 2, at("本文1"), true);
        assert_eq!(below, Some(at("# 三") + 2));
        assert_eq!(f.skip(DOC, at("# 三"), at("本文2"), true), Some(title));
        // 左右の移動では、すぐ隣の見える文字へ
        assert_eq!(
            f.skip(DOC, at("\n本文1"), at("本文1"), false),
            Some(at("# 三"))
        );
        let left = f.skip(DOC, at("# 三"), at("# 三") - 1, false);
        assert_eq!(left, Some(at("\n本文1")));
        assert_eq!(f.skip(DOC, title, at("# 三"), true), None);
        // 最後まで隠れていたら、動かない
        f.apply(DOC, at("# 三"), Op::Close);
        assert_eq!(f.skip(DOC, at("# 三"), at("本文3"), true), Some(at("# 三")));
        assert_eq!(f.skip(DOC, at("# 三"), DOC.len(), true), Some(at("# 三")));
        // 検索などで飛んだときは、そこが見えるように開く（ほかは畳んだまま）
        assert!(f.reveal(DOC, at("本文2")));
        assert_eq!(shown(&f, DOC), "前\n# 一\n本文1\n## 二\n本文2\n# 三\n");
        assert!(!f.reveal(DOC, at("本文2")));
        assert!(f.reveal(DOC, DOC.len()));
        assert!(f.hidden().is_empty());
    }
}
