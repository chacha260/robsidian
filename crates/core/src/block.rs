//! 見出しより細かい単位: ブロックの目印（`^id`）と、コメント（`%%…%%`）。
//!
//! どちらも使うときだけ本文から求める（索引には持たない。ほとんどのノートには無いので）。

use crate::parse::{self, closes_fence, fence_marker, frontmatter_end, Heading};
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::ops::Range;

/// リンク先にできるひとまとまり（段落・リストの項目・引用・表・コードブロックなど）。見出しは含まない
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// 行の範囲（0始まり）。リストの項目は、その下の子の項目も含む
    pub lines: Range<usize>,
    /// 一覧に見せる文（`^id` は除く）
    pub text: String,
    pub id: Option<String>,
    /// `^id` のバイト範囲（前の空白を含む）
    pub id_span: Option<Range<usize>>,
    /// 新しい `^id` を書き足すバイト位置
    insert: usize,
    /// `^id` を、空行を挟んだ次の行に書く（表・コード・引用。行の中に書くと中身になってしまう）
    alone: bool,
}

struct Line<'a> {
    start: usize,
    text: &'a str,
}

impl Line<'_> {
    fn trimmed(&self) -> &str {
        self.text.trim()
    }

    fn indent(&self) -> usize {
        self.text
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum()
    }
}

/// 行の終わりの `^id`: (前の空白を含む開始位置, id)
pub fn trailing_id(line: &str) -> Option<(usize, &str)> {
    let end = line.trim_end();
    let at = end.rfind('^')?;
    let id = &end[at + 1..];
    let ok = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let before = end[..at].trim_end();
    (ok && (before.is_empty() || before.len() < at)).then_some((before.len(), id))
}

/// リストの項目なら、記号の長さ（`- ` は2、`12. ` は4）
fn list_marker(trimmed: &str) -> Option<usize> {
    if ["- ", "* ", "+ "].iter().any(|m| trimmed.starts_with(m)) {
        return Some(2);
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &trimmed[digits..];
    (digits > 0 && (rest.starts_with(". ") || rest.starts_with(") "))).then_some(digits + 2)
}

fn is_heading(trimmed: &str) -> bool {
    let level = trimmed.bytes().take_while(|&c| c == b'#').count();
    (1..=6).contains(&level)
        && (trimmed.len() == level || trimmed[level..].starts_with([' ', '\t']))
}

fn is_rule(trimmed: &str) -> bool {
    let mut chars = trimmed.chars().filter(|c| !c.is_whitespace());
    let Some(first @ ('-' | '*' | '_')) = chars.next() else {
        return false;
    };
    let mut n = 1;
    chars.all(|c| {
        n += 1;
        c == first
    }) && n >= 3
}

/// `n` 行目から始まる表示数式 `$$…$$`。（最後の行, 中身のTeX）
pub fn display_math(lines: &[&str], n: usize) -> Option<(usize, String)> {
    let first = lines[n].trim_end_matches(['\n', '\r']).trim();
    let after = first.strip_prefix("$$")?;
    if let Some(tex) = after.strip_suffix("$$") {
        // 1行の `$$…$$`（`$$` だけの行は開きとみなす）
        if !after.is_empty() {
            return (!tex.trim().is_empty()).then(|| (n, tex.to_string()));
        }
    }
    let mut tex = after.to_string();
    for (k, raw) in lines.iter().enumerate().skip(n + 1).take(200) {
        let l = raw.trim_end_matches(['\n', '\r']).trim_end();
        // 途中でコードブロックが始まるなら、数式ではない
        if fence_marker(l.trim_start()).is_some() {
            return None;
        }
        if let Some(last) = l.strip_suffix("$$") {
            tex.push('\n');
            tex.push_str(last);
            return (!tex.trim().is_empty()).then_some((k, tex));
        }
        tex.push('\n');
        tex.push_str(l);
    }
    None
}

/// `lines[i]` から始まるコードブロックか表示数式の、最後の行
pub(crate) fn verbatim_end(lines: &[&str], i: usize) -> Option<usize> {
    let t = lines[i].trim();
    if let Some(open) = fence_marker(t) {
        let close = (i + 1..lines.len()).find(|&k| closes_fence(lines[k].trim_start(), open));
        return Some(close.unwrap_or(lines.len() - 1));
    }
    display_math(lines, i).map(|(end, _)| end)
}

/// 本文のブロックを、上から順に返す
pub fn blocks(text: &str) -> Vec<Block> {
    let mut at = 0;
    let lines: Vec<Line> = text
        .split_inclusive('\n')
        .map(|raw| {
            let start = at;
            at += raw.len();
            Line {
                start,
                text: raw.trim_end_matches(['\n', '\r']),
            }
        })
        .collect();
    let plain: Vec<&str> = lines.iter().map(|l| l.text).collect();
    let body = frontmatter_end(text).unwrap_or(0);
    let hidden = comments(text, body, true);
    // 行がまるごとコメントの中なら、リンク先にしない（目印を付けるとコメントの外に出てしまう）
    let commented = |l: &Line| {
        let end = l.start + l.text.trim_end().len();
        hidden
            .iter()
            .any(|r| r.start <= end - l.trimmed().len() && end <= r.end)
    };
    let mut i = lines.partition_point(|l| l.start < body);
    let mut out: Vec<Block> = Vec::new();
    // すぐ前のブロック（単独の行の `^id` が指すもの）と、続いているリストの最初の行
    let mut prev: Option<usize> = None;
    let mut list: Option<usize> = None;
    let content_end = |l: &Line| l.start + l.text.trim_end().len();
    while i < lines.len() {
        let t = lines[i].trimmed();
        if t.is_empty() {
            i += 1;
            continue;
        }
        if let Some((0, id)) = trailing_id(t) {
            let span = Some(lines[i].start..content_end(&lines[i]));
            match (prev, list) {
                // リストの後の単独の `^id` は、リスト全体を指す
                (Some(p), Some(first)) => {
                    let b = Block {
                        lines: first..out[p].lines.end,
                        text: plain[first].trim().to_string(),
                        id: Some(id.to_string()),
                        id_span: span,
                        insert: 0,
                        alone: true,
                    };
                    out.push(b);
                }
                (Some(p), None) if out[p].id.is_none() => {
                    out[p].id = Some(id.to_string());
                    out[p].id_span = span;
                }
                _ => {}
            }
            prev = None;
            list = None;
            i += 1;
            continue;
        }
        if is_heading(t) || is_rule(t) || commented(&lines[i]) {
            prev = None;
            list = None;
            i += 1;
            continue;
        }
        if let Some(end) = verbatim_end(&plain, i) {
            out.push(Block {
                lines: i..end + 1,
                text: plain[i..=end]
                    .iter()
                    .take(3)
                    .map(|l| l.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
                id: None,
                id_span: None,
                insert: content_end(&lines[end]),
                alone: true,
            });
            prev = Some(out.len() - 1);
            list = None;
            i = end + 1;
            continue;
        }
        let marker = list_marker(t);
        let mut own = i + 1;
        while own < lines.len() {
            let t = lines[own].trimmed();
            if t.is_empty()
                || list_marker(t).is_some()
                || is_heading(t)
                || fence_marker(t).is_some()
                || t.starts_with("$$")
                || matches!(trailing_id(t), Some((0, _)))
                || commented(&lines[own])
            {
                break;
            }
            own += 1;
        }
        let mut end = own;
        if marker.is_some() {
            // 子の項目（字下げの深い行）まで。間の空行は、その後ろに続きがあるときだけ含める
            let indent = lines[i].indent();
            let mut k = own;
            while k < lines.len() {
                if lines[k].trimmed().is_empty() {
                    k += 1;
                    continue;
                }
                if lines[k].indent() <= indent {
                    break;
                }
                k += 1;
                end = k;
            }
            list = list.or(Some(i));
        } else if lines[i].indent() == 0 {
            // 字下げした段落は、リストの項目の続き
            list = None;
        }
        let last = &lines[own - 1];
        let alone = marker.is_none() && t.starts_with(['>', '|']);
        let found = (!alone).then(|| trailing_id(last.text)).flatten();
        let mut label: Vec<&str> = plain[i..own].iter().take(4).map(|l| l.trim()).collect();
        if let Some(m) = marker {
            label[0] = &label[0][m..];
        }
        let mut label = label.join(" ");
        if let Some((cut, _)) = found.and_then(|_| trailing_id(&label)) {
            label.truncate(cut);
        }
        out.push(Block {
            lines: i..end,
            text: label,
            id: found.map(|(_, id)| id.to_string()),
            id_span: found.map(|(cut, _)| last.start + cut..content_end(last)),
            insert: content_end(last),
            alone,
        });
        prev = Some(out.len() - 1);
        i = own;
    }
    out
}

impl Block {
    /// `text` の中でまだ使っていない id を作る
    pub fn new_id(&self, text: &str) -> String {
        let used: Vec<String> = blocks(text).into_iter().filter_map(|b| b.id).collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        (0u32..)
            .map(|n| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (now, n, &self.text).hash(&mut h);
                format!("{:06x}", h.finish() & 0xff_ffff)
            })
            .find(|id| !used.contains(id))
            .expect("endless")
    }

    /// `text` の中のこのブロックに `^id` を付けるための、書き足し（バイト位置, 文字列）
    pub fn add_id(&self, text: &str, id: &str) -> (usize, String) {
        let insert = if self.alone {
            // 次の行に文が続くなら、空行を挟む（`^id` がその段落の一部にならないように）
            let next = text[self.insert..].split('\n').nth(1).unwrap_or("");
            let gap = if next.trim().is_empty() { "" } else { "\n" };
            format!("\n\n^{id}{gap}")
        } else {
            format!(" ^{id}")
        };
        (self.insert, insert)
    }
}

/// コールアウトの最初の行（`> [!種類]` 、折りたたみの `+` `-` 付きも）なら、
/// (小文字の種類, 引用記号の後ろから数えた記法の長さ)。
pub fn callout_kind(line: &str) -> Option<(String, usize)> {
    let t = line.trim_start().strip_prefix('>')?.trim_start();
    let rest = t.strip_prefix("[!")?;
    let end = rest.find(']')?;
    let kind = &rest[..end];
    if kind.is_empty()
        || !kind
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let mut len = 2 + end + 1;
    if matches!(t.as_bytes().get(len), Some(b'+' | b'-')) {
        len += 1;
    }
    Some((kind.to_lowercase(), len))
}

/// 見出しをリンクの `#…` と比べる形にする。Obsidian は、リンクに書けない記号（`#^|:%[]`）を空白にして書く。
/// GitHub 風の `#my-heading` とも合うように、空白は `-` にする
pub(crate) fn heading_key(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| if "#^|:%[]".contains(c) { ' ' } else { c })
        .collect();
    parse::slug(&plain)
}

/// リンクの `#…` に書く見出し（書けない記号は空白にする）
pub(crate) fn heading_link(text: &str) -> String {
    let plain = text.replace(['#', '^', '|', ':', '%', '[', ']'], " ");
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `#` の後ろの指定に合う見出しの番号。`A#B` のような入れ子の指定は、最後の見出しで探す
pub fn find_heading(headings: &[Heading], want: &str) -> Option<usize> {
    let want = want.rsplit('#').next().unwrap_or(want).trim();
    let lower = want.to_lowercase();
    if let Some(i) = headings
        .iter()
        .position(|h| h.text.trim().to_lowercase() == lower)
    {
        return Some(i);
    }
    let key = heading_key(want);
    if key.is_empty() {
        return None;
    }
    headings.iter().position(|h| heading_key(&h.text) == key)
}

/// `#` の後ろの指定（`見出し` か `^id`）が指す行の範囲。
/// 見出しは、次の同じ深さ以上の見出しの手前まで。無ければ None
pub fn section(text: &str, want: &str) -> Option<Range<usize>> {
    let last = want.rsplit('#').next().unwrap_or(want).trim();
    if let Some(id) = last.strip_prefix('^') {
        return blocks(text)
            .into_iter()
            .find(|b| b.id.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(id)))
            .map(|b| b.lines);
    }
    let headings = parse::parse(text).headings;
    let i = find_heading(&headings, want)?;
    let end = headings[i + 1..]
        .iter()
        .find(|x| x.level <= headings[i].level)
        .map_or_else(|| text.lines().count(), |x| x.line);
    Some(headings[i].line..end)
}

/// コメント（`%%…%%`）のバイト範囲。`start` は本文の開始位置（frontmatter の中は見ない）。
///
/// - コードブロック・インラインコード・表示数式の中は、コメントではない
/// - 行の先頭の `%%` は、次の `%%` まで。閉じが無ければ最後まで（Obsidian と同じ。書きかけのメモを
///   書き出しに載せないためにも、広い方に倒す）
/// - 行の途中の `%%` は、`across` なら同じ段落の中、そうでなければ同じ行の中で閉じるものだけ
///   （「50%%」のような文字を、離れた所の `%%` とつなげないように）
pub fn comments(text: &str, start: usize, across: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if !text[start..].contains("%%") {
        return out;
    }
    let lines: Vec<&str> = text[start..].split_inclusive('\n').collect();
    let mut at = start;
    // この位置までは、見終わっている（コメントの中）
    let mut done = start;
    let mut verbatim: Option<usize> = None;
    for (n, raw) in lines.iter().enumerate() {
        let line_start = at;
        let line_end = at + raw.len();
        at = line_end;
        if verbatim.is_some_and(|end| n <= end) || line_end <= done {
            continue;
        }
        let line = raw.trim_end_matches(['\n', '\r']);
        if done <= line_start {
            verbatim = verbatim_end(&lines, n);
            if verbatim.is_some() {
                continue;
            }
        }
        let b = line.as_bytes();
        let mut i = done.saturating_sub(line_start);
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'`' => {
                    let run = b[i..].iter().take_while(|&&c| c == b'`').count();
                    let ticks = &line[i..i + run];
                    i += run + line[i + run..].find(ticks).map_or(0, |c| c + run);
                }
                b'%' if b.get(i + 1) == Some(&b'%') => {
                    let open = line_start + i;
                    let from = open + 2;
                    let own_line = line[..i].trim().is_empty();
                    let limit = if own_line {
                        text.len()
                    } else if across && !line.trim_start().starts_with('|') {
                        // 段落の終わり（空行）まで
                        let mut end = line_end;
                        for next in &lines[n + 1..] {
                            if next.trim_matches([' ', '\t', '>', '\n', '\r']).is_empty() {
                                break;
                            }
                            end += next.len();
                        }
                        end
                    } else {
                        line_start + line.len()
                    };
                    let close = text[from..limit].find("%%").map(|c| from + c + 2);
                    match close.or(own_line.then_some(text.len())) {
                        Some(end) => {
                            out.push(open..end);
                            done = end;
                            i = end - line_start;
                        }
                        None => i += 2,
                    }
                }
                _ => i += 1,
            }
        }
    }
    out
}

/// 画面や書き出しで見せる本文: コメントを除き、`^id` を `mark(id)` に置き換える
pub fn visible(text: &str, mark: impl Fn(&str) -> String) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    let body = frontmatter_end(text).unwrap_or(0);
    for r in comments(text, body, true).into_iter().rev() {
        out.to_mut().replace_range(r, "");
    }
    if out.contains('^') {
        let found: Vec<Block> = blocks(&out)
            .into_iter()
            .filter(|b| b.id.is_some())
            .collect();
        let mut spans: Vec<(Range<usize>, String)> = found
            .into_iter()
            .filter_map(|b| Some((b.id_span?, mark(&b.id?))))
            .collect();
        spans.sort_by_key(|(r, _)| r.start);
        for (r, m) in spans.into_iter().rev() {
            out.to_mut().replace_range(r, &m);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "---\na: 1\n---\n# 見出し\n一つ目の\n段落 ^p1\n\n- 親 ^oya\n  - 子 ^ko\n\n  続き\n- 次\n\n^list\n\n| a |\n|---|\n\n^tbl\n\n```\nx ^no\n```\n二つ目 x^2\n";

    fn lines(want: &str) -> Option<Range<usize>> {
        section(DOC, want)
    }

    #[test]
    fn finds_blocks_and_headings() {
        assert_eq!(lines("^p1"), Some(4..6));
        assert_eq!(lines("^OYA"), Some(7..11));
        assert_eq!(lines("^ko"), Some(8..9));
        assert_eq!(lines("^list"), Some(7..12));
        assert_eq!(lines("^tbl"), Some(15..17));
        assert_eq!(lines("^no"), None);
        assert_eq!(lines("^2"), None);
        assert_eq!(lines("見出し"), Some(3..24));
        let b = blocks(DOC);
        assert_eq!(b[0].text, "一つ目の 段落");
        assert_eq!(b[1].text, "親");
        let texts: Vec<String> = blocks("一 %%a%%\n%%\n二\n\n三\n%%\n四\n")
            .into_iter()
            .map(|b| b.text)
            .collect();
        assert_eq!(texts, ["一 %%a%%", "四"]);
    }

    #[test]
    fn heading_links_ignore_symbols() {
        let h = parse::parse("# Q&A: [[a|b]] とは\n## My Heading\n").headings;
        assert_eq!(find_heading(&h, "Q&A a b とは"), Some(0));
        assert_eq!(find_heading(&h, "x#my-heading"), Some(1));
        assert_eq!(find_heading(&h, "無い"), None);
        assert_eq!(find_heading(&h, ""), None);
    }

    #[test]
    fn new_ids_point_back_to_the_block() {
        for doc in [
            "段落の\n文  \n\n次",
            "- 一\n- 二\n  - 三\n",
            "| a |\n|---|\n| 1 |\n",
            "```\ncode\n```\nすぐ下の文",
            "> 引用\n\n後",
            "$$\nx\n$$",
        ] {
            for (i, b) in blocks(doc).iter().enumerate() {
                let id = b.new_id(doc);
                let (at, insert) = b.add_id(doc, &id);
                let mut out = doc.to_string();
                out.insert_str(at, &insert);
                assert_eq!(
                    section(&out, &format!("^{id}")),
                    Some(b.lines.clone()),
                    "{doc:?} の {i} 番目 → {out:?}"
                );
                assert_eq!(visible(&out, |_| String::new()).trim_end(), {
                    let mut plain = doc.to_string();
                    let at = b.insert;
                    let gap = if b.alone {
                        insert.replace(&format!("^{id}"), "")
                    } else {
                        String::new()
                    };
                    plain.insert_str(at, &gap);
                    // 段落の終わりの空白は残る
                    plain.trim_end().to_string()
                });
            }
        }
    }

    #[test]
    fn comments_are_hidden() {
        let hide = |t: &str| visible(t, |_| String::new()).into_owned();
        assert_eq!(hide("a %%秘密%% b"), "a  b");
        assert_eq!(hide("%%\n秘密\n\n# 見出し\n%%\n公開"), "\n公開");
        assert_eq!(hide("公開\n%% 閉じていない\n秘密"), "公開\n");
        assert_eq!(hide("文 %%秘\n密%% 後"), "文  後");
        assert_eq!(hide("- 一 %%a%% %%b%%\n- 二"), "- 一  \n- 二");
        // コメントではないもの
        for same in [
            "`%%a%%` b",
            "```mermaid\n%% a\n%% b\n```",
            "50%% と\n\n60%% の間",
            "$$\n%% a\n$$",
            "\\%% a %",
            "---\nx: \"%%a%%\"\n---\n本文",
        ] {
            assert_eq!(hide(same), same);
        }
        assert_eq!(visible("文 ^x1\n", |id| format!("<{id}>")), "文<x1>\n");
    }
}
