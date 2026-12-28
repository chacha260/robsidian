//! プレビュー用にMarkdownを変換する。
//!
//! `[[wikilink]]` をクリック可能な通常のMarkdownリンク（`rob:` スキーム）へ、
//! 埋め込み画像を絶対パスの `file://` URIへ書き換える。

use robsidian_core::search::{self, QueryResult};
use robsidian_core::{parse, LinkKind, Vault};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SCHEME: &str = "rob:";

/// 設定の「コアプラグイン」のうち、プレビューとエディタの組版に効くもの。
/// ホバーや埋め込みなど、設定を持たない場所からも組版するので、ここに置いておく
static BASES: AtomicBool = AtomicBool::new(true);
static AUDIO: AtomicBool = AtomicBool::new(true);
static PAGE_PREVIEW: AtomicBool = AtomicBool::new(true);
static BOOKMARKS: AtomicBool = AtomicBool::new(true);
static FILE_RECOVERY: AtomicBool = AtomicBool::new(true);

pub fn set_features(f: &crate::config::Features) {
    BASES.store(f.bases, Ordering::Relaxed);
    AUDIO.store(f.audio, Ordering::Relaxed);
    PAGE_PREVIEW.store(f.page_preview, Ordering::Relaxed);
    BOOKMARKS.store(f.bookmarks, Ordering::Relaxed);
    FILE_RECOVERY.store(f.file_recovery, Ordering::Relaxed);
}

/// マウスを乗せたときにノートの中身を見せるか（ページプレビュー）
pub fn page_preview_on() -> bool {
    PAGE_PREVIEW.load(Ordering::Relaxed)
}

pub fn bookmarks_on() -> bool {
    BOOKMARKS.load(Ordering::Relaxed)
}

pub fn file_recovery_on() -> bool {
    FILE_RECOVERY.load(Ordering::Relaxed)
}

/// 埋め込んだ音声をその場で鳴らすか
pub fn audio_on() -> bool {
    AUDIO.load(Ordering::Relaxed)
}

const IMAGE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

pub fn is_image(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_EXTS.contains(&ext.to_lowercase().as_str()))
}

/// URLとして安全な文字以外をすべてパーセントエンコードする。
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `rob:` リンクのリンク先部分を作る。
pub fn encode_target(target: &str) -> String {
    encode(target)
}

/// `rob:` リンクから元のリンク先文字列を取り出す。
pub fn decode_link(url: &str) -> Option<String> {
    url.strip_prefix(SCHEME).map(parse::percent_decode)
}

pub fn file_uri(vault: &Vault, rel: &str) -> String {
    let abs = vault.abs(rel).display().to_string().replace('\\', "/");
    if abs.starts_with('/') {
        format!("file://{abs}")
    } else {
        format!("file:///{abs}")
    }
}

pub fn to_preview(text: &str, from: &str, vault: &Vault) -> String {
    let today = chrono::Local::now().date_naive();
    // コメント（%%…%%）と、行の終わりの `^id` は見せない
    let text = robsidian_core::block::visible(text, |_| String::new());
    let expanded = expand_embeds(&text, from, vault);
    let expanded = expand_queries(&expanded, vault, today);
    let expanded = if BASES.load(Ordering::Relaxed) {
        expand_bases(&expanded, from, vault)
    } else {
        expanded
    };
    let expanded = split_callout_titles(&expanded);
    let expanded = hard_line_breaks(&expanded);
    let text = expanded.as_str();
    let parsed = parse::parse(text);
    let mut out = text.to_string();
    let mut links: Vec<&parse::Link> = parsed.links.iter().chain(&parsed.local_links).collect();
    links.sort_by_key(|l| l.full.start);
    for link in links.into_iter().rev() {
        let image = link
            .embed
            .then(|| vault.resolve_file(&link.target, from))
            .flatten()
            .filter(|p| is_image(p));
        match link.kind {
            LinkKind::Wiki => {
                let replacement = if let Some(img) = image {
                    format!("![{}](<{}>)", link.target, file_uri(vault, img))
                } else {
                    let mut label = match (&link.alias, &link.heading) {
                        (Some(a), _) if !a.is_empty() => a.clone(),
                        // 同じノートの中へのリンク（`[[#見出し]]`）
                        (_, Some(h)) if link.target.is_empty() => h.clone(),
                        (_, Some(h)) => format!("{} › {h}", link.target),
                        _ => link.target.clone(),
                    };
                    // 埋め込んだ音声は、クリックでその場で鳴らす
                    if link.embed && audio_on() && crate::player::is_audio(&link.target) {
                        label = format!("▶ {label}");
                    }
                    let target = match &link.heading {
                        Some(h) => format!("{}#{h}", link.target),
                        None => link.target.clone(),
                    };
                    format!("[{label}]({SCHEME}{})", encode(&target))
                };
                out.replace_range(link.full.clone(), &replacement);
            }
            LinkKind::Markdown if link.target.is_empty() => {
                let to = format!("#{}", link.heading.as_deref().unwrap_or_default());
                out.replace_range(link.span.clone(), &format!("{SCHEME}{}", encode(&to)));
            }
            LinkKind::Markdown => {
                if let Some(img) = image {
                    out.replace_range(link.span.clone(), &format!("<{}>", file_uri(vault, img)));
                } else if !link.embed && vault.resolve(&link.target, from).is_some() {
                    out.replace_range(
                        link.span.clone(),
                        &format!("{SCHEME}{}", encode(&link.target)),
                    );
                }
            }
        }
    }
    out.split_off(parsed.body_start)
}

/// ` ```rob-query ` ブロックを、条件に合うノートやタスクのリストに置き換える。
/// タスクはチェックボックスにしない（本文のチェックボックスとの対応がずれないように）。
pub fn expand_queries(text: &str, vault: &Vault, today: chrono::NaiveDate) -> String {
    if !text.contains("rob-query") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let fence = t
            .strip_prefix("```")
            .filter(|rest| rest.trim() == "rob-query");
        if fence.is_none() {
            out.push_str(line);
            continue;
        }
        let mut query = String::new();
        let mut closed = false;
        for inner in lines.by_ref() {
            if inner.trim_start().starts_with("```") {
                closed = true;
                break;
            }
            query.push_str(inner.trim());
            query.push(' ');
        }
        if !closed {
            // 閉じていないブロックは書きかけとみなし、そのまま見せる
            out.push_str(line);
            out.push_str(&query);
            continue;
        }
        out.push_str(&render_query(query.trim(), vault, today));
    }
    out
}

/// Bases を表にする: ` ```base ` ブロックと、`![[ファイル.base]]` / `![[ファイル.base#ビュー]]` だけの行。
pub fn expand_bases(text: &str, from: &str, vault: &Vault) -> String {
    if !text.contains("```base") && !text.contains(".base") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let t = line.trim();
        // ![[ファイル.base#ビュー]]
        if let Some(inner) = t.strip_prefix("![[").and_then(|r| r.strip_suffix("]]")) {
            let (file, view) = match inner.split_once('#') {
                Some((f, v)) => (f.trim(), Some(v.trim())),
                None => (inner.split('|').next().unwrap_or(inner).trim(), None),
            };
            if file.ends_with(".base") {
                let rel = vault.resolve_file(file, from).map(str::to_string);
                let yaml = rel
                    .as_deref()
                    .and_then(|r| std::fs::read_to_string(vault.abs(r)).ok());
                out.push_str(&match yaml {
                    Some(y) => render_base(&y, view, vault),
                    None => format!("*Base が見つかりません: {file}*\n\n"),
                });
                continue;
            }
        }
        // ```base
        if line
            .trim_start()
            .strip_prefix("```")
            .is_some_and(|r| r.trim() == "base")
        {
            let mut yaml = String::new();
            let mut closed = false;
            for inner in lines.by_ref() {
                if inner.trim_start().starts_with("```") {
                    closed = true;
                    break;
                }
                yaml.push_str(inner);
            }
            if closed {
                out.push_str(&render_base(&yaml, None, vault));
            } else {
                // 書きかけのブロックは、そのまま見せる
                out.push_str(line);
                out.push_str(&yaml);
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

fn render_base(yaml: &str, view: Option<&str>, vault: &Vault) -> String {
    use robsidian_core::bases;
    let table = bases::parse(yaml).and_then(|b| bases::run(vault, &b, view));
    match table {
        Ok(t) => format!(
            "> Base ・{} ・{}件\n\n{}\n",
            t.view,
            t.total,
            bases::to_markdown(&t)
        ),
        Err(e) => format!("*Base を表にできません: {e:#}*\n\n"),
    }
}

fn note_link(path: &str) -> String {
    let stem = path.strip_suffix(".md").unwrap_or(path);
    let name = stem.rsplit('/').next().unwrap_or(stem);
    format!("[[{stem}|{name}]]")
}

pub fn render_query(query: &str, vault: &Vault, today: chrono::NaiveDate) -> String {
    let mut md = String::new();
    let errors = search::query_errors(query);
    let caption = |n: usize| format!("> クエリ `{query}` ・{n}件\n\n");
    match search::run_query(vault, query, today) {
        QueryResult::Notes(hits) => {
            md.push_str(&caption(hits.len()));
            for h in &hits {
                md.push_str(&format!("- {}\n", note_link(&h.path)));
            }
        }
        QueryResult::Tasks(tasks) => {
            md.push_str(&caption(tasks.len()));
            for t in &tasks {
                let mark = if t.task.done() { "■" } else { "□" };
                let due = match t.task.due {
                    Some(d) if d < today && !t.task.done() => format!(" **（期限切れ {d}）**"),
                    Some(d) => format!("（期日 {d}）"),
                    None => String::new(),
                };
                md.push_str(&format!(
                    "- {mark} {}{due} — {}\n",
                    t.task.text,
                    note_link(&t.path)
                ));
            }
        }
    }
    if !errors.is_empty() {
        md.push_str(&format!("\n*解釈できない条件: {}*\n", errors.join(", ")));
    }
    md.push('\n');
    md
}

/// プレビューの描画と同じ解析の設定
fn md_options() -> pulldown_cmark::Options {
    use pulldown_cmark::Options;
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
}

/// Obsidian の既定（「厳密な改行」がオフ）と同じく、段落の中の改行を、そのまま改行として見せる。
/// 段落の中の改行（SoftBreak）の前に空白を2つ足して、Markdown の強制改行にする。
/// コードブロックの中は SoftBreak にならないので変わらない。
pub fn hard_line_breaks(text: &str) -> String {
    use pulldown_cmark::{Event, Parser};
    let mut out = String::new();
    let mut last = 0;
    for (e, r) in Parser::new_ext(text, md_options()).into_offset_iter() {
        if !matches!(e, Event::SoftBreak) {
            continue;
        }
        // コールアウトの種類だけの行（`> [!NOTE]`）の後は変えない（コールアウトと見なされなくなるので）
        let line_start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
        let line = text[line_start..r.start].trim_start_matches(['>', ' ', '\t']);
        if line.trim_end().starts_with("[!") {
            continue;
        }
        out.push_str(&text[last..r.start]);
        out.push_str("  ");
        last = r.start;
    }
    if last == 0 {
        return text.to_string();
    }
    out.push_str(&text[last..]);
    out
}

/// プレビューの描画と同じ解析で、タスクのチェックボックス `[ ]` の位置を順に返す。
pub fn task_markers(text: &str) -> Vec<Range<usize>> {
    use pulldown_cmark::{Event, Parser};
    Parser::new_ext(text, md_options())
        .into_offset_iter()
        .filter_map(|(e, r)| matches!(e, Event::TaskListMarker(_)).then_some(r))
        .collect()
}

/// プレビューでチェックボックスが切り替えられたとき（`before` → `after`）、元のノートの本文で
/// 同じ番号のタスクを切り替えた本文を返す。
pub fn toggle_from_preview(source: &str, before: &str, after: &str) -> Option<String> {
    let at = before
        .bytes()
        .zip(after.bytes())
        .position(|(a, b)| a != b)?;
    let k = task_markers(before)
        .iter()
        .position(|r| r.start <= at && at < r.end)?;
    let body = parse::parse(source).body_start;
    // コメントの中のタスクは、プレビューには出ていない
    let hidden = robsidian_core::block::comments(source, body, true);
    let marker = task_markers(&source[body..])
        .into_iter()
        .filter(|m| !hidden.iter().any(|h| h.contains(&(body + m.start))))
        .nth(k)?;
    let (start, end) = (body + marker.start, body + marker.end);
    // プレビュー側の新しい状態と違えば、元のノートのタスクを切り替える
    // （完了日や繰り返しの次の回も付ける。core::task::toggle）
    let checked = after[at..].starts_with('x') || after[at..].starts_with('X');
    let inner = &source[start + 1..end - 1];
    if (inner != " ") == checked {
        return Some(source.to_string());
    }
    let line = source[..start].matches('\n').count();
    robsidian_core::task::toggle(source, line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_checkbox_maps_to_source() {
        let source = "---\ntags: [a]\n---\n- [ ] one [[Link]]\n```\n- [ ] code\n```\n- [x] two\n";
        let before = "- [ ] one [Link](rob:Link)\n```\n- [ ] code\n```\n- [x] two\n";
        let after = before.replacen("[x]", "[ ]", 1);
        let out = toggle_from_preview(source, before, &after).unwrap();
        assert!(out.ends_with("- [ ] two\n"));
        let after = before.replacen("[ ] one", "[x] one", 1);
        let out = toggle_from_preview(source, before, &after).unwrap();
        assert!(out.contains("- [x] one [[Link]]"));
        assert!(out.contains("- [ ] code"));
        assert!(toggle_from_preview(source, before, before).is_none());
    }

    #[test]
    fn query_blocks_expand() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.md"),
            "- [ ] 牛乳 📅 2026-01-01\n- [x] 済",
        )
        .unwrap();
        std::fs::write(dir.path().join("b.md"), "#tag").unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let src = "x\n```rob-query\ntask:todo\n```\ny\n```rob-query\ntag:tag\n```\n";
        let out = expand_queries(src, &v, today);
        assert!(out.contains("- □ 牛乳 **（期限切れ 2026-01-01）** — [[a|a]]"));
        assert!(out.contains("- [[b|b]]"));
        assert!(out.starts_with("x\n") && out.contains("y\n"));
        // 結果にチェックボックスは無い
        assert!(task_markers(&out).is_empty());
        let unclosed = "```rob-query\ntask:todo";
        assert!(expand_queries(unclosed, &v, today).contains("rob-query"));
    }
}

/// 行が `![[ノート]]` だけなら、そのノートの抜粋を引用ブロックとして展開する（画像は対象外）。
/// 抜粋の中のタスクは □ / ■ にする（プレビューのチェックボックスと元のノートの対応がずれないように）。
/// 展開は1段だけ（抜粋の中の埋め込みはリンクになる）。
pub fn expand_embeds(text: &str, from: &str, vault: &Vault) -> String {
    if !text.contains("![[") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut fence = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        }
        let target = (!fence).then(|| crate::editor::embed_only(line)).flatten();
        let resolved = target.as_deref().and_then(|t| {
            let heading = crate::hover::split_target(t).1;
            let path = crate::hover::embed_path(vault, t, from)?;
            Some((path, heading.map(str::to_string)))
        });
        let Some((path, heading)) = resolved else {
            out.push_str(line);
            continue;
        };
        let Some(note) = vault.note(&path) else {
            out.push_str(line);
            continue;
        };
        let excerpt = crate::hover::excerpt(&note.text, heading.as_deref());
        let title = match &heading {
            Some(h) if !h.starts_with('^') => format!("{} › {h}", note.name),
            _ => note.name.clone(),
        };
        let stem = path.strip_suffix(".md").unwrap_or(&path);
        let to = heading.map(|h| format!("#{h}")).unwrap_or_default();
        out.push_str(&format!("> **[[{stem}{to}|{title}]]**\n>\n"));
        for l in excerpt.lines() {
            let l = match robsidian_core::task::task_in_line(l) {
                Some((at, status, _)) => {
                    let mark = if matches!(status, 'x' | 'X' | '-') {
                        "■"
                    } else {
                        "□"
                    };
                    format!("{}{mark}{}", &l[..at - 1], &l[at + status.len_utf8() + 1..])
                }
                None => l.to_string(),
            };
            out.push_str(&format!("> {l}\n"));
        }
        out.push('\n');
    }
    out
}

/// `> [!note]+ タイトル` を `> [!NOTE]` と `> **タイトル**` の2行に分ける
/// （プレビューの描画は、行が `[!種類]` だけのときにコールアウトとして扱うため）。
pub fn split_callout_titles(text: &str) -> String {
    if !text.contains("[!") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for line in text.split_inclusive('\n') {
        let Some((kind, len)) = crate::editor::callout_kind(line) else {
            out.push_str(line);
            continue;
        };
        let lead_end = line.find('>').map_or(0, |i| i + 1);
        let after = &line[lead_end..];
        let marker_start = lead_end + (after.len() - after.trim_start().len());
        let quote = &line[..marker_start];
        let title = line[marker_start + len..].trim();
        out.push_str(&format!("{}[!{}]\n", quote, kind.to_uppercase()));
        if !title.is_empty() {
            // タイトルの後に空の引用行を入れて、本文と別の段落にする
            out.push_str(&format!("{quote}**{title}**\n{}\n", quote.trim_end()));
        }
    }
    out
}

/// Obsidianのコールアウトの種類（プレビューの描画に渡す）。
pub fn alerts() -> egui_commonmark::AlertBundle {
    const KINDS: [&str; 30] = [
        "note",
        "abstract",
        "summary",
        "tldr",
        "info",
        "todo",
        "tip",
        "hint",
        "important",
        "success",
        "check",
        "done",
        "question",
        "help",
        "faq",
        "warning",
        "caution",
        "attention",
        "failure",
        "fail",
        "missing",
        "danger",
        "error",
        "bug",
        "example",
        "quote",
        "cite",
        "seealso",
        "memo",
        "idea",
    ];
    egui_commonmark::AlertBundle::from_alerts(
        KINDS
            .iter()
            .map(|k| egui_commonmark::Alert {
                accent_color: crate::editor::callout_color(k),
                icon: '●',
                identifier: k.to_uppercase(),
                identifier_rendered: crate::editor::callout_label(k),
            })
            .collect(),
    )
}

#[cfg(test)]
mod callout_tests {
    use super::*;

    #[test]
    fn soft_breaks_become_line_breaks() {
        assert_eq!(hard_line_breaks("a\nb\n\nc\n"), "a  \nb\n\nc\n");
        // コードブロックの中は変えない
        let code = "```\na\nb\n```\n";
        assert_eq!(hard_line_breaks(code), code);
        // コールアウトの種類の行の後は変えないが、本文の改行は変える
        assert_eq!(
            hard_line_breaks("> [!NOTE]\n> a\n> b\n"),
            "> [!NOTE]\n> a  \n> b\n"
        );
    }

    #[test]
    fn callout_titles_are_split() {
        assert_eq!(
            split_callout_titles("> [!tip]- 便利\n> 本文\n"),
            "> [!TIP]\n> **便利**\n>\n> 本文\n"
        );
        assert_eq!(split_callout_titles("> [!note]\n> b"), "> [!NOTE]\n> b");
        assert_eq!(split_callout_titles("plain [!x]"), "plain [!x]");
    }

    #[test]
    fn comments_blocks_and_local_links() {
        let dir = tempfile::tempdir().unwrap();
        let a = "公開 %%秘密%%\n\n%%\n- [ ] 隠れたタスク\n%%\n\n- [ ] 見える ^t1\n\n[[#^t1|ここ]] [[b#^x]] [上](#節)\n\n![[b#^x]]\n\n![[#^t1]]\n";
        std::fs::write(dir.path().join("a.md"), a).unwrap();
        std::fs::write(dir.path().join("b.md"), "前\n\n- 項目 ^x\n- 次\n").unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let out = to_preview(a, "a.md", &v);
        for hidden in ["秘密", "隠れた", "%%", "^t1\n", "次"] {
            assert!(!out.contains(hidden), "{hidden}: {out}");
        }
        assert!(out.contains("[ここ](rob:%23%5Et1)"), "{out}");
        assert!(out.contains("[上](rob:%23%E7%AF%80)"), "{out}");
        assert!(
            out.contains("> **[b](rob:b%23%5Ex)**\n>  \n> - 項目") || out.contains("> - 項目"),
            "{out}"
        );
        assert!(out.contains("> - □ 見える"), "{out}");
        assert_eq!(decode_link("rob:%23%5Et1").as_deref(), Some("#^t1"));
        // 見えている1つ目のチェックボックスは、コメントの中のタスクではなく、2つ目のタスク
        let after = out.replacen("[ ]", "[x]", 1);
        let toggled = toggle_from_preview(a, &out, &after).unwrap();
        assert!(toggled.contains("- [ ] 隠れたタスク"));
        assert!(toggled.contains("- [x] 見える ✅"));
        assert!(toggled.contains(" ^t1\n"));
    }

    #[test]
    fn embeds_expand_once_without_checkboxes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.md"),
            "# A\n- [ ] 未\n- [x] 済\n## 節\n中身",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b.md"),
            "x\n![[a]]\n![[a#節]]\n```\n![[a]]\n```\n",
        )
        .unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let out = expand_embeds(&v.note("b.md").unwrap().text, "b.md", &v);
        assert!(out.contains("> **[[a|a]]**\n>\n> # A\n> - □ 未\n> - ■ 済\n"));
        assert!(out.contains("> **[[a#節|a › 節]]**\n>\n> ## 節\n> 中身\n"));
        // コードブロックの中は展開しない
        assert!(out.contains("```\n![[a]]\n```"));
        assert!(task_markers(&out).is_empty());
    }
}
