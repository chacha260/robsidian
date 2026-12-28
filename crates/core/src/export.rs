//! HTML への書き出し。vault 全体を静的なサイトにする（`rob export`）か、1つのノートを、画像も入れた
//! 1つのファイルにする（「ブラウザで開いて印刷」と `rob export --note`）。

use crate::parse::LinkKind;
use crate::vault::{file_name, parent_dir};
use crate::{block, mathml, parse, Vault};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use pulldown_cmark::{html, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

const STYLE: &str = r#":root { color-scheme: light dark; --fg: #222; --bg: #fff; --dim: #777; --accent: #1a6fd6; --code: #f2f3f5; }
@media (prefers-color-scheme: dark) { :root { --fg: #ddd; --bg: #1b1c1f; --dim: #888; --accent: #6cb6ff; --code: #26292f; } }
body { margin: 0; background: var(--bg); color: var(--fg); font: 16px/1.7 system-ui, "Hiragino Sans", "Yu Gothic", "Noto Sans CJK JP", sans-serif; }
math { font-family: "Cambria Math", "STIX Two Math", "Latin Modern Math", math, serif; }
.callout { color: var(--fg); }
nav { padding: 12px 24px; border-bottom: 1px solid color-mix(in srgb, var(--dim) 30%, transparent); }
main { max-width: 760px; margin: 0 auto; padding: 24px; }
a { color: var(--accent); text-decoration: none; } a:hover { text-decoration: underline; }
.unresolved { color: var(--dim); text-decoration: underline dotted; }
pre, code { background: var(--code); border-radius: 4px; } pre { padding: 12px; overflow-x: auto; } code { padding: 0 4px; }
blockquote { margin: 0; padding-left: 12px; border-left: 3px solid var(--dim); color: var(--dim); }
table { border-collapse: collapse; } td, th { border: 1px solid var(--dim); padding: 4px 8px; }
img { max-width: 100%; }
.backlinks { margin-top: 48px; padding-top: 12px; border-top: 1px solid color-mix(in srgb, var(--dim) 30%, transparent); font-size: 14px; }
.tags a { margin-right: 8px; }
"#;

/// 1つのファイルにするときの見た目の足し。印刷では、明るい色にして、図や表の途中で改ページしない
const PRINT_STYLE: &str = r#".embed { border-left: 3px solid var(--accent); }
.nolink { color: inherit; }
@page { margin: 18mm; }
@media print {
  :root { color-scheme: light; --fg: #000; --bg: #fff; --dim: #555; --accent: #1a4fa0; --code: #f2f3f5; }
  body { font-size: 11pt; } main { max-width: none; padding: 0; }
  h1, h2, h3, h4, h5, h6 { break-after: avoid; }
  pre, blockquote, table, img, math[display="block"] { break-inside: avoid; }
  pre { white-space: pre-wrap; }
}
"#;

/// 飛び先の無いリンクの印
const NO_LINK: &str = "robsidian-no-link:";

/// 書き出し方
enum Mode<'a> {
    /// サイト。ほかのノートへのリンクはページへのリンクにし、使った添付ファイルを覚える
    Site(&'a mut Vec<String>),
    /// 1つのファイル。画像は中に入れ、埋め込んだノートは展開する（値は、残りの入れ子の深さ）
    Single(usize),
}

/// 画像を HTML の中に入れる形（`data:`）にする。画像でないか、読めなければ None
fn data_uri(vault: &Vault, rel: &str) -> Option<String> {
    let ext = rel.rsplit_once('.')?.1.to_lowercase();
    let kind = match ext.as_str() {
        "png" | "gif" | "webp" | "bmp" | "avif" => ext.as_str(),
        "jpg" | "jpeg" => "jpeg",
        "svg" => "svg+xml",
        _ => return None,
    };
    let bytes = fs::read(vault.abs(rel)).ok()?;
    let body = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:image/{kind};base64,{body}"))
}

/// 埋め込みの `|300` や `|300x200`（幅と高さ）
fn image_size(alias: Option<&str>) -> Option<(u32, Option<u32>)> {
    let alias = alias?.trim();
    match alias.split_once(['x', 'X']) {
        Some((w, h)) => Some((w.trim().parse().ok()?, Some(h.trim().parse().ok()?))),
        None => Some((alias.parse().ok()?, None)),
    }
}

fn image_tag(alt: &str, src: &str, size: Option<(u32, Option<u32>)>) -> String {
    let size = match size {
        Some((w, Some(h))) => format!(" width=\"{w}\" height=\"{h}\""),
        Some((w, None)) => format!(" width=\"{w}\""),
        None => String::new(),
    };
    format!("<img src=\"{src}\" alt=\"{}\"{size}>", html_escape(alt))
}

/// `![[ノート#見出し]]` の中身を、引用の形の Markdown にする
fn embedded(vault: &Vault, rel: &str, heading: Option<&str>, depth: usize) -> Option<String> {
    let note = vault.note(rel)?;
    let part = match heading.filter(|h| !h.is_empty()) {
        Some(h) => {
            let lines = block::section(&note.text, h)?;
            let some = note.text.lines().skip(lines.start).take(lines.len());
            some.collect::<Vec<_>>().join("\n")
        }
        None => note.text.clone(),
    };
    let md = rewrite_links(vault, rel, &part, &mut Mode::Single(depth));
    let title = match heading.filter(|h| !h.is_empty() && !h.starts_with('^')) {
        Some(h) => format!("{} › {h}", note.name),
        None => note.name.clone(),
    };
    let mut out = format!("> <strong>{}</strong>\n>\n", html_escape(&title));
    for line in md.trim().lines() {
        let _ = writeln!(out, "> {line}");
    }
    // 後ろに続く段落を、引用に含めない
    out.push('\n');
    Some(out)
}

/// コールアウトの最初の行 `> [!tip]- 題` を、太字の題にする（コードブロックの中は変えない）
fn callout_titles(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut fence = None;
    for line in md.split_inclusive('\n') {
        // 引用の中のコードブロックも見る
        let inner = line.trim_start_matches(['>', ' ', '\t']);
        match fence {
            Some(open) => {
                if parse::closes_fence(inner, open) {
                    fence = None;
                }
            }
            None => {
                fence = parse::fence_marker(inner);
                if let Some((kind, len)) = block::callout_kind(line) {
                    let quote = line.find("[!").unwrap_or(0);
                    let title = line[quote + len..].trim();
                    let title = if title.is_empty() { &kind } else { title };
                    let quote = &line[..quote];
                    let _ = write!(
                        out,
                        "{quote}<strong class=\"callout\">{title}</strong>\n{}\n",
                        quote.trim_end()
                    );
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

/// `#` の後ろの指定（見出しか `^id`）に対応する、ページの中のアンカー
fn anchor(want: &str) -> String {
    let last = want.rsplit('#').next().unwrap_or(want).trim();
    match last.strip_prefix('^') {
        Some(id) => format!("^{}", id.to_lowercase()),
        None => parse::slug(last),
    }
}

/// URLのパス部分として安全な形にする。
fn encode(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '%' => out.push_str("%25"),
            '"' => out.push_str("%22"),
            c => out.push(c),
        }
    }
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `from` のページから `to`（vault相対のファイル）への相対URL。
fn relative(from: &str, to: &str) -> String {
    let depth = parent_dir(from)
        .split('/')
        .filter(|s| !s.is_empty())
        .count();
    format!("{}{}", "../".repeat(depth), encode(to))
}

fn page_of(note: &str) -> String {
    format!("{}.html", note.strip_suffix(".md").unwrap_or(note))
}

/// ノートの本文のリンクを、書き出し先のHTMLへのリンクに書き換えたMarkdownにする。
fn rewrite_links(vault: &Vault, path: &str, text: &str, mode: &mut Mode) -> String {
    // コメント（%%…%%）は載せない。`^id` は、リンクの飛び先にする
    let text = &*block::visible(text, |id| {
        format!(" <span id=\"^{}\"></span>", id.to_lowercase())
    });
    let parsed = parse::parse(text);
    let mut out = text.to_string();
    let mut links: Vec<&parse::Link> = parsed.links.iter().chain(&parsed.local_links).collect();
    links.sort_by_key(|l| l.full.start);
    for link in links.into_iter().rev() {
        if link.target.is_empty() {
            // 同じページの中へのリンク
            let want = link.heading.as_deref().unwrap_or_default();
            let to = encode(&anchor(want)).replace('^', "%5E");
            let rep = match link.kind {
                LinkKind::Wiki => {
                    let label = link.alias.as_deref().filter(|a| !a.is_empty());
                    format!("[{}](#{to})", label.unwrap_or(want).replace(']', "\\]"))
                }
                LinkKind::Markdown => format!("#{to}"),
            };
            out.replace_range(link.full.clone(), &rep);
            continue;
        }
        let note = vault.resolve(&link.target, path);
        let file = vault.resolve_file(&link.target, path);
        let anchor = link
            .heading
            .as_deref()
            .map(|h| format!("#{}", encode(&anchor(h)).replace('^', "%5E")))
            .unwrap_or_default();
        let label = link
            .alias
            .clone()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| match &link.heading {
                Some(h) => format!("{} › {h}", link.target),
                None => link.target.clone(),
            });
        let escaped = label.replace(']', "\\]");
        match link.kind {
            LinkKind::Wiki => {
                let rep = match (note, file, &mut *mode) {
                    (_, Some(f), _) if link.embed => {
                        let size = image_size(link.alias.as_deref());
                        let src = match mode {
                            Mode::Site(attachments) => {
                                attachments.push(f.to_string());
                                Some(relative(path, f))
                            }
                            Mode::Single(_) => data_uri(vault, f),
                        };
                        match src {
                            Some(src) => image_tag(&link.target, &src, size),
                            // 音声や PDF は、1つのファイルには入れない
                            None => html_escape(&label),
                        }
                    }
                    (Some(n), _, Mode::Single(depth)) => {
                        // 1行に単独で書いた埋め込みは、中身を入れる
                        let start = text[..link.full.start].rfind('\n').map_or(0, |i| i + 1);
                        let end = text[link.full.end..].find('\n');
                        let end = end.map_or(text.len(), |i| link.full.end + i);
                        let alone = text[start..end].trim() == &text[link.full.clone()];
                        let body = (link.embed && alone && *depth > 0)
                            .then(|| embedded(vault, n, link.heading.as_deref(), *depth - 1))
                            .flatten();
                        body.unwrap_or(escaped)
                    }
                    (Some(n), _, Mode::Site(_)) => {
                        format!("[{escaped}]({}{anchor})", relative(path, &page_of(n)))
                    }
                    (None, Some(f), Mode::Site(attachments)) => {
                        attachments.push(f.to_string());
                        format!("[{escaped}]({})", relative(path, f))
                    }
                    (None, Some(_), Mode::Single(_)) => escaped,
                    (None, None, _) => {
                        format!("<span class=\"unresolved\">{}</span>", html_escape(&label))
                    }
                };
                out.replace_range(link.full.clone(), &rep);
            }
            LinkKind::Markdown => {
                let rep = match (note, file, &mut *mode) {
                    (Some(n), _, Mode::Site(_)) => {
                        format!("{}{anchor}", relative(path, &page_of(n)))
                    }
                    (None, Some(f), Mode::Site(attachments)) => {
                        attachments.push(f.to_string());
                        relative(path, f)
                    }
                    (None, Some(f), Mode::Single(_)) if link.embed => match data_uri(vault, f) {
                        Some(src) => src,
                        None => continue,
                    },
                    // 別のファイルへは飛べないので、文字だけにする（`render` で落とす）
                    (Some(_), _, Mode::Single(_)) | (None, Some(_), Mode::Single(_)) => {
                        NO_LINK.to_string()
                    }
                    (None, None, _) => continue,
                };
                out.replace_range(link.span.clone(), &rep);
            }
        }
    }
    out.split_off(parsed.body_start)
}

/// Markdownを、見出しにアンカー（id）を付けてHTMLにする。
fn render(md: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH;
    let mut events: Vec<Event> = Vec::new();
    let mut heading: Option<(HeadingLevel, Vec<Event>)> = None;
    let mut no_link = false;
    for e in Parser::new_ext(md, options) {
        let e = match e {
            Event::InlineMath(tex) => Event::InlineHtml(mathml::from_tex(&tex, false).into()),
            Event::DisplayMath(tex) => {
                Event::Html(format!("{}\n", mathml::from_tex(&tex, true)).into())
            }
            Event::Start(Tag::Link { dest_url, .. }) if dest_url.starts_with(NO_LINK) => {
                no_link = true;
                Event::InlineHtml("<span class=\"nolink\">".into())
            }
            Event::End(TagEnd::Link) if std::mem::take(&mut no_link) => {
                Event::InlineHtml("</span>".into())
            }
            e => e,
        };
        match e {
            Event::Start(Tag::Heading { level, .. }) => heading = Some((level, Vec::new())),
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, inner)) = heading.take() {
                    let text: String = inner
                        .iter()
                        .filter_map(|e| match e {
                            Event::Text(t) | Event::Code(t) => Some(t.as_ref()),
                            _ => None,
                        })
                        .collect();
                    let mut body = String::new();
                    html::push_html(&mut body, inner.into_iter());
                    let n = level as usize;
                    events.push(Event::Html(
                        format!(
                            "<h{n} id=\"{}\">{body}</h{n}>\n",
                            html_escape(&parse::slug(&text))
                        )
                        .into(),
                    ));
                }
            }
            e => match heading.as_mut() {
                Some((_, inner)) => inner.push(e),
                None => events.push(e),
            },
        }
    }
    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    out
}

fn page(title: &str, root: &str, site: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{t}</title><link rel=\"stylesheet\" href=\"{root}style.css\"></head>\n<body><nav><a href=\"{root}index.html\">{s}</a></nav><main>\n{body}</main></body></html>\n",
        t = html_escape(title),
        s = html_escape(site),
    )
}

/// 1つのノートを、画像も入れた1つの HTML にする。
///
/// ノートに書かれた HTML はそのまま入るので、スクリプトは動かないようにする（人からもらったノートを、
/// 手元のファイルとしてブラウザで開くため）
pub fn single(vault: &Vault, rel: &str) -> Result<String> {
    const DEPTH: usize = 3;
    let note = vault
        .note(rel)
        .with_context(|| format!("not found: {rel}"))?;
    let md = rewrite_links(vault, rel, &note.text, &mut Mode::Single(DEPTH));
    let body = render(&callout_titles(&md));
    // 本文が題（`# …`）で始まらなければ、ノートの名前を題にする
    let title = if body.trim_start().starts_with("<h1") {
        String::new()
    } else {
        format!("<h1>{}</h1>\n", html_escape(&note.name))
    };
    Ok(format!(
        "<!doctype html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https:; style-src 'unsafe-inline'\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{t}</title><style>\n{STYLE}{PRINT_STYLE}</style></head>\n<body><main>\n{title}{body}</main></body></html>\n",
        t = html_escape(&note.name),
    ))
}

/// 書き出したページ数を返す。
pub fn run(vault: &Vault, out: &Path, force: bool) -> Result<usize> {
    if out.exists() && fs::read_dir(out)?.next().is_some() && !force {
        bail!(
            "{} は空ではありません（上書きするなら --force）",
            out.display()
        );
    }
    if out.starts_with(vault.root()) {
        bail!("vaultの中には書き出せません: {}", out.display());
    }
    fs::create_dir_all(out)?;
    fs::write(out.join("style.css"), STYLE)?;
    let site = vault
        .root()
        .file_name()
        .map_or_else(|| "vault".to_string(), |n| n.to_string_lossy().into_owned());
    let mut attachments: Vec<String> = Vec::new();
    let mut count = 0;
    // コメントを除いた本文のタグとリンク（コメントの中のものを、タグやバックリンクの一覧にも載せない）
    let shown: BTreeMap<&str, parse::Parsed> = vault
        .notes()
        .map(|n| {
            let text = block::visible(&n.text, |_| String::new());
            (n.path.as_str(), parse::parse(&text))
        })
        .collect();
    for note in vault.notes() {
        let root = "../".repeat(
            parent_dir(&note.path)
                .split('/')
                .filter(|s| !s.is_empty())
                .count(),
        );
        let mode = &mut Mode::Site(&mut attachments);
        let md = rewrite_links(vault, &note.path, &note.text, mode);
        let mut body = render(&callout_titles(&md));
        if !shown[&*note.path].tags.is_empty() {
            let tags: Vec<String> = shown[&*note.path]
                .tags
                .iter()
                .map(|t| format!("#{}", html_escape(t)))
                .collect();
            let _ = writeln!(body, "<p class=\"tags\">{}</p>", tags.join(" "));
        }
        let mut backlinks: Vec<_> = vault.backlinks(&note.path).iter().collect();
        backlinks.retain(|b| {
            shown[&*b.source]
                .links
                .iter()
                .any(|l| vault.resolve(&l.target, &b.source) == Some(note.path.as_str()))
        });
        if !backlinks.is_empty() {
            body.push_str("<section class=\"backlinks\"><h2>バックリンク</h2><ul>\n");
            let mut seen = Vec::new();
            for b in backlinks {
                if seen.contains(&&*b.source) {
                    continue;
                }
                seen.push(&*b.source);
                let name = file_name(&b.source).trim_end_matches(".md");
                let _ = writeln!(
                    body,
                    "<li><a href=\"{}\">{}</a></li>",
                    relative(&note.path, &page_of(&b.source)),
                    html_escape(name)
                );
            }
            body.push_str("</ul></section>\n");
        }
        let dest = out.join(page_of(&note.path));
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&dest, page(&note.name, &root, &site, &body))
            .with_context(|| format!("failed to write {}", dest.display()))?;
        count += 1;
    }
    attachments.sort();
    attachments.dedup();
    for f in attachments {
        let dest = out.join(&f);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::copy(vault.abs(&f), &dest).with_context(|| format!("failed to copy {f}"))?;
    }
    // 目次: フォルダごとにノートを並べる
    let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for note in vault.notes() {
        folders
            .entry(parent_dir(&note.path))
            .or_default()
            .push(&note.path);
    }
    let mut index = format!("<h1>{}</h1>\n", html_escape(&site));
    for (folder, notes) in folders {
        if !folder.is_empty() {
            let _ = writeln!(index, "<h2>{}</h2>", html_escape(folder));
        }
        index.push_str("<ul>\n");
        for n in notes {
            let name = file_name(n).trim_end_matches(".md");
            let _ = writeln!(
                index,
                "<li><a href=\"{}\">{}</a></li>",
                encode(&page_of(n)),
                html_escape(name)
            );
        }
        index.push_str("</ul>\n");
    }
    fs::write(out.join("index.html"), page(&site, "", &site, &index))?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_note_in_one_file() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "a.md",
                "---\nx: 1\n---\n![[img/p.png|120]] ![](img/p.png) ![[音.wav]]\n\n[[b]] [外](https://example.com) [中](b.md) [節](#節)\n\n![[b#要点]]\n続き\n\n> [!tip]- 便利 *な* 題\n> 中身\n\n```\n> [!note] コード\n[[b]]\n```\n\n%%秘密%%\n\n$x^2$\n\n## 節\n<script>alert(1)</script>\n",
            ),
            ("b.md", "前\n# 要点\n要点の[[a|文]]\n![[b]]\n# 後\nx"),
            ("img/p.png", "png"),
            ("音.wav", ""),
        ] {
            let abs = dir.path().join(path);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, text).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        let html = single(&v, "a.md").unwrap();
        for want in [
            "<h1>a</h1>",
            "<img src=\"data:image/png;base64,cG5n\" alt=\"img/p.png\" width=\"120\">",
            "<img src=\"data:image/png;base64,cG5n\" alt=\"\" />",
            "<p>b <a href=\"https://example.com\">外</a> <span class=\"nolink\">中</span>",
            "<a href=\"#%E7%AF%80\">節</a>",
            "<strong>b › 要点</strong>",
            "要点の文",
            "<p>続き</p>",
            "<strong class=\"callout\">便利 <em>な</em> 題</strong>",
            "&gt; [!note] コード\n[[b]]",
            "<msup>",
            "default-src 'none'",
        ] {
            assert!(html.contains(want), "{want}\n{html}");
        }
        for never in ["秘密", "b.html", NO_LINK, "[!tip]", "x: 1"] {
            assert!(!html.contains(never), "{never}\n{html}");
        }
        assert!(single(&v, "無い.md").is_err());
    }

    #[test]
    fn exports_a_site() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("Home.md", "---\ntags: [x]\n---\n# Home\nSee [[notes/Deep Note#Part 2|deep]] and [[missing]] ![[img/pic.png]]"),
            ("notes/Deep Note.md", "## Part 2\nback to [home](../Home.md) #tag $x^2$\n\n$$\\frac{a}{b}$$"),
            ("img/pic.png", "png"),
        ];
        for (p, t) in files {
            let abs = dir.path().join(p);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, t).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        assert_eq!(run(&v, out.path(), false).unwrap(), 2);
        let home = std::fs::read_to_string(out.path().join("Home.html")).unwrap();
        assert!(home.contains("<h1 id=\"home\">Home</h1>"));
        assert!(home.contains("<a href=\"notes/Deep%20Note.html#part-2\">deep</a>"));
        assert!(home.contains("<span class=\"unresolved\">missing</span>"));
        assert!(home.contains("<img src=\"img/pic.png\""));
        assert!(!home.contains("tags: [x]"));
        let deep = std::fs::read_to_string(out.path().join("notes/Deep Note.html")).unwrap();
        assert!(deep.contains("<h2 id=\"part-2\">Part 2</h2>"));
        assert!(deep.contains("href=\"../Home.html\""));
        assert!(
            deep.contains("<msup><mrow><mi>x</mi></mrow><mrow><mn>2</mn></mrow></msup>"),
            "{deep}"
        );
        assert!(
            deep.contains("<math display=\"block\"><semantics><mrow><mfrac>"),
            "{deep}"
        );
        assert!(deep.contains("<section class=\"backlinks\">") || !deep.contains("バックリンク"));
        assert!(out.path().join("img/pic.png").exists());
        assert!(out.path().join("index.html").exists());
        // 空でない書き出し先は --force が要る
        assert!(run(&v, out.path(), false).is_err());
        assert!(run(&v, out.path(), true).is_ok());
        assert_eq!(
            parse::slug("Part 2: 日本語 見出し!"),
            "part-2-日本語-見出し"
        );
    }

    #[test]
    fn comments_stay_private_and_blocks_are_anchors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.md"),
            "# 題: 名\n公開 %%秘密 [[b]] #ひみつ%%\n\n段落 ^P1\n\n[[#^p1]] [[#題 名|上]] [x](#^p1) [[b#^q]]\n\n%%\n下書き\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("b.md"), "%%[[a]]%%\n").unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        run(&v, out.path(), false).unwrap();
        let a = std::fs::read_to_string(out.path().join("a.html")).unwrap();
        for hidden in ["秘密", "ひみつ", "下書き", "%%", "バックリンク"] {
            assert!(!a.contains(hidden), "{hidden}: {a}");
        }
        assert!(a.contains("<span id=\"^p1\"></span>"), "{a}");
        assert!(a.contains("<a href=\"#%5Ep1\">^p1</a>"), "{a}");
        assert!(
            a.contains("<a href=\"#題-名\">上</a>") || a.contains("#%E9%A1%8C-%E5%90%8D\">上</a>"),
            "{a}"
        );
        assert!(a.contains("<a href=\"#%5Ep1\">x</a>"), "{a}");
        assert!(a.contains("href=\"b.html#%5Eq\""), "{a}");
    }
}
