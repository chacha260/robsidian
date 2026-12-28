//! ほかのアプリからの貼り付け: クリップボードの HTML を Markdown にする。
//!
//! 相手はブラウザや Word などが作った断片なので、壊れた HTML でも読める所だけを読む。
//! 残すのは、見出し・段落・リスト・引用・表・コード・強調・リンク・画像・数式だけ。
//! リンクと画像は Web とメールのものだけを残し、スクリプトなどは捨てる。

use crate::table;

/// これより大きいものは変換しない（文字だけを貼り付ける）
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// これより深い入れ子は、平らにして読む
const MAX_DEPTH: usize = 100;

enum Node {
    Text(String),
    Element(Element),
}

#[derive(Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

impl Element {
    fn attr(&self, name: &str) -> &str {
        let found = self.attrs.iter().find(|(k, _)| k == name);
        found.map_or("", |(_, v)| v.as_str())
    }

    /// `style` の中の値（空白を除いた小文字）
    fn style(&self, name: &str) -> String {
        for part in self.attr("style").split(';') {
            if let Some((k, v)) = part.split_once(':') {
                if k.trim().eq_ignore_ascii_case(name) {
                    return v.split_whitespace().collect::<String>().to_lowercase();
                }
            }
        }
        String::new()
    }

    fn is(&self, names: &[&str]) -> bool {
        names.contains(&self.name.as_str())
    }

    fn bold(&self) -> bool {
        match self.style("font-weight").as_str() {
            // Google ドキュメントは、全体を「太字ではない <b>」で包む
            "normal" | "400" | "300" | "lighter" => false,
            "bold" | "bolder" | "600" | "700" | "800" | "900" => !self.is_heading(),
            _ => self.is(&["b", "strong"]),
        }
    }

    fn italic(&self) -> bool {
        match self.style("font-style").as_str() {
            "normal" => false,
            "italic" | "oblique" => true,
            _ => self.is(&["i", "em", "cite", "dfn"]),
        }
    }

    fn is_heading(&self) -> bool {
        heading_level(&self.name).is_some()
    }

    /// 見えないもの
    fn hidden(&self) -> bool {
        self.is(&[
            "head", "script", "style", "title", "meta", "link", "template", "noscript", "svg",
            "button", "select", "iframe", "object",
        ]) || self.style("display") == "none"
            // Word が箇条書きの記号として入れる文字
            || self.style("mso-list") == "ignore"
            || self
                .attr("class")
                .split_whitespace()
                .any(|c| c == "katex-html")
    }

    fn is_block(&self) -> bool {
        self.is_heading()
            || self.is(&[
                "address",
                "article",
                "aside",
                "blockquote",
                "body",
                "center",
                "dd",
                "details",
                "div",
                "dl",
                "dt",
                "fieldset",
                "figcaption",
                "figure",
                "footer",
                "form",
                "header",
                "hr",
                "html",
                "li",
                "main",
                "nav",
                "ol",
                "p",
                "pre",
                "section",
                "summary",
                "table",
                "tbody",
                "td",
                "tfoot",
                "th",
                "thead",
                "tr",
                "ul",
            ])
    }
}

fn heading_level(name: &str) -> Option<usize> {
    match name.as_bytes() {
        [b'h', n @ b'1'..=b'6'] => Some(usize::from(n - b'0')),
        _ => None,
    }
}

// ---- 読み取り ----

const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 新しい要素が始まると、閉じたことになる要素（`<li>a<li>b` など）と、それを探すのをやめる要素
fn closes(name: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match name {
        "li" => (&["li"], &["ul", "ol"]),
        "tr" => (&["tr"], &["table"]),
        "td" | "th" => (&["td", "th"], &["tr", "table"]),
        "tbody" | "thead" | "tfoot" => (&["tbody", "thead", "tfoot"], &["table"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        _ => (&[], &[]),
    }
}

fn parse(html: &str) -> Vec<Node> {
    let mut stack = vec![Element::default()];
    let close = |stack: &mut Vec<Element>, to: usize| {
        while stack.len() > to {
            let done = stack.pop().expect("not empty");
            stack
                .last_mut()
                .expect("root")
                .children
                .push(Node::Element(done));
        }
    };
    let mut rest = html;
    while !rest.is_empty() {
        let at = rest.find('<').unwrap_or(rest.len());
        if at > 0 {
            let text = decode(&rest[..at]);
            stack
                .last_mut()
                .expect("root")
                .children
                .push(Node::Text(text));
            rest = &rest[at..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |i| &after[i + 3..]);
            continue;
        }
        if !rest.contains('>') {
            // もうタグは無い
            let text = decode(rest);
            stack
                .last_mut()
                .expect("root")
                .children
                .push(Node::Text(text));
            break;
        }
        let Some((tag, after)) = read_tag(rest) else {
            // タグではない `<`
            stack
                .last_mut()
                .expect("root")
                .children
                .push(Node::Text("<".into()));
            rest = &rest[1..];
            continue;
        };
        rest = after;
        match tag {
            Tag::Other => {}
            Tag::End(name) => {
                if let Some(i) = stack
                    .iter()
                    .rposition(|e| e.name == name)
                    .filter(|&i| i > 0)
                {
                    close(&mut stack, i);
                }
            }
            Tag::Start(element, empty) => {
                let (same, stop) = closes(&element.name);
                let open = stack.iter().rposition(|e| e.is(same) || e.is(stop));
                if let Some(i) = open.filter(|&i| i > 0 && stack[i].is(same)) {
                    close(&mut stack, i);
                }
                if element.is_block() {
                    if let Some(i) = stack.iter().rposition(|e| e.name == "p") {
                        close(&mut stack, i);
                    }
                }
                if element.is(&["script", "style", "title"]) {
                    // 中身は HTML として読まない
                    let end = format!("</{}", element.name);
                    let at = rest.match_indices("</").find(|(i, _)| {
                        let tag = rest.as_bytes().get(*i..i + end.len());
                        tag.is_some_and(|t| t.eq_ignore_ascii_case(end.as_bytes()))
                    });
                    rest = at.map_or("", |(i, _)| &rest[i..]);
                } else if empty || element.is(&VOID) || stack.len() > MAX_DEPTH {
                    let parent = stack.last_mut().expect("root");
                    parent.children.push(Node::Element(element));
                } else {
                    stack.push(element);
                }
            }
        }
    }
    close(&mut stack, 1);
    stack.pop().expect("root").children
}

enum Tag {
    /// 始まりのタグと、`/>` で終わるか
    Start(Element, bool),
    End(String),
    /// 宣言など、読み飛ばすもの
    Other,
}

/// 先頭の `<` から始まるタグと、その後ろ
fn read_tag(s: &str) -> Option<(Tag, &str)> {
    let body = &s[1..];
    let first = body.chars().next()?;
    if first == '!' || first == '?' {
        let end = body.find('>')?;
        return Some((Tag::Other, &body[end + 1..]));
    }
    let name_end = |s: &str| {
        s.find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(s.len())
    };
    if let Some(body) = body.strip_prefix('/') {
        if !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        let end = body.find('>')?;
        let name = body[..name_end(body).min(end)].to_ascii_lowercase();
        return Some((Tag::End(name), &body[end + 1..]));
    }
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let n = name_end(body);
    let mut element = Element {
        name: body[..n].to_ascii_lowercase(),
        ..Default::default()
    };
    let mut rest = &body[n..];
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('>') {
            return Some((Tag::Start(element, false), after));
        }
        if let Some(after) = rest.strip_prefix("/>") {
            return Some((Tag::Start(element, true), after));
        }
        if let Some(after) = rest.strip_prefix('/') {
            rest = after;
            continue;
        }
        if rest.is_empty() {
            return None;
        }
        let n = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| c.is_whitespace() || "=>/".contains(*c))
            .map_or(rest.len(), |(i, _)| i);
        let name = rest[..n].to_ascii_lowercase();
        rest = rest[n..].trim_start();
        let mut value = String::new();
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| "\"'".contains(*c));
            if let Some(q) = quote {
                let end = after[1..].find(q)?;
                value = decode(&after[1..=end]);
                rest = &after[end + 2..];
            } else {
                let end = after
                    .find(|c: char| c.is_whitespace() || c == '>')
                    .unwrap_or(after.len());
                value = decode(&after[..end]);
                rest = &after[end..];
            }
        }
        element.attrs.push((name, value));
    }
}

/// `&amp;` などを文字に戻す
fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let name = rest
            .bytes()
            .take(11)
            .position(|b| b == b';')
            .map(|e| &rest[1..e]);
        let found = name.and_then(|n| {
            if let Some(num) = n.strip_prefix('#') {
                let code = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => num.parse(),
                };
                return code.ok().and_then(char::from_u32).filter(|c| *c != '\0');
            }
            Some(match n {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                "copy" => '©',
                "reg" => '®',
                "trade" => '™',
                "hellip" => '…',
                "mdash" => '—',
                "ndash" => '–',
                "lsquo" => '‘',
                "rsquo" => '’',
                "ldquo" => '“',
                "rdquo" => '”',
                "laquo" => '«',
                "raquo" => '»',
                "bull" => '•',
                "middot" => '·',
                "times" => '×',
                "yen" => '¥',
                _ => return None,
            })
        });
        match (found, name) {
            (Some(c), Some(n)) => {
                out.push(c);
                rest = &rest[n.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---- 書き出し ----

/// 外側ですでに付いている飾り
#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    mark: bool,
    link: bool,
}

/// 続いた空白を1つにする（`<br>` の改行は残す）
fn push_text(out: &mut String, text: &str) {
    for c in text.chars() {
        // 全角の空白は、字下げに使われるので残す
        let space = c.is_ascii_whitespace() || c == '\u{a0}' || c == '\u{200b}';
        if !space {
            out.push(c);
        } else if c != '\u{200b}' && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    }
}

/// Markdown の記号として読まれてしまう文字の前に `\` を付ける
fn escape(text: &str, link: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let linkish = link || text.contains("](");
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(i + 1).copied();
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
        let special = match c {
            '\\' => next.is_some_and(|n| n.is_ascii_punctuation()),
            '`' => true,
            '*' => !(space(prev) && space(next)),
            '_' => !(word(prev) && word(next)) && !(space(prev) && space(next)),
            '[' => linkish || matches!(next, Some('[' | '^')),
            ']' => link,
            '<' => next.is_some_and(|n| n.is_ascii_alphabetic() || n == '/' || n == '!'),
            '~' | '=' => next == Some(c) && prev != Some(c),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 行の先頭にあると、見出しやリストになってしまうものを防ぐ
fn escape_start(line: &str) -> String {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let after = &line[digits..];
    if (1..=9).contains(&digits) && (after.starts_with(". ") || after.starts_with(") ")) {
        return format!("{}\\{after}", &line[..digits]);
    }
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    let heading = (1..=6).contains(&hashes) && line[hashes..].starts_with(' ');
    let bullet = ["- ", "+ ", "* "].iter().any(|b| line.starts_with(b));
    let rule = line.len() >= 3 && line.bytes().all(|b| b == b'-');
    if heading || bullet || rule || line.starts_with(['>', '|']) {
        return format!("\\{line}");
    }
    line.to_string()
}

fn text_of(nodes: &[Node], out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if e.name == "br" => out.push('\n'),
            Node::Element(e) if e.hidden() => {}
            Node::Element(e) => text_of(&e.children, out),
        }
    }
}

fn find<'a>(nodes: &'a [Node], test: &dyn Fn(&Element) -> bool) -> Option<&'a Element> {
    nodes.iter().find_map(|n| match n {
        Node::Element(e) if test(e) => Some(e),
        Node::Element(e) => find(&e.children, test),
        Node::Text(_) => None,
    })
}

/// 開いてよいリンクと画像
fn web_url(url: &str, mail: bool) -> Option<String> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let ok = lower.starts_with("https://")
        || lower.starts_with("http://")
        || (mail && lower.starts_with("mailto:"));
    ok.then(|| {
        let mut out = String::new();
        for c in url.chars() {
            match c {
                '(' => out.push_str("%28"),
                ')' => out.push_str("%29"),
                '<' => out.push_str("%3C"),
                '>' => out.push_str("%3E"),
                c if c.is_whitespace() => out.push_str("%20"),
                c => out.push(c),
            }
        }
        out
    })
}

/// 前後の空白を外に出して、`marker` で囲む
fn wrap(out: &mut String, inner: &str, marker: &str) {
    let body = inner.trim();
    if body.is_empty() || body.contains("\n\n") {
        out.push_str(inner);
        return;
    }
    let start = inner.len() - inner.trim_start().len();
    push_text(out, &inner[..start]);
    // 改行をまたぐ強調は効かないことがあるので、行ごとに囲む
    let lines: Vec<String> = body
        .lines()
        .map(|l| match l.trim() {
            "" => String::new(),
            l => format!("{marker}{l}{marker}"),
        })
        .collect();
    out.push_str(&lines.join("\n"));
    push_text(out, &inner[start + body.len()..]);
}

fn code_span(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let ticks = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{text}{pad}{ticks}")
}

fn inline(nodes: &[Node], style: Style, out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => push_text(out, &escape(t, style.link)),
            Node::Element(e) => inline_element(e, style, out),
        }
    }
}

fn inline_element(e: &Element, style: Style, out: &mut String) {
    if e.hidden() {
        return;
    }
    match e.name.as_str() {
        "br" => {
            let end = out.trim_end_matches(' ').len();
            out.truncate(end);
            out.push('\n');
            return;
        }
        "img" => {
            if let Some(src) = web_url(e.attr("src"), false) {
                let alt = e.attr("alt").replace(['\n', '[', ']', '|'], " ");
                out.push_str(&format!("![{}]({src})", alt.trim()));
            }
            return;
        }
        "input" => {
            if e.attr("type").eq_ignore_ascii_case("checkbox") {
                let on = e.attrs.iter().any(|(k, _)| k == "checked");
                out.push_str(if on { "[x] " } else { "[ ] " });
            }
            return;
        }
        "code" | "kbd" | "samp" | "tt" => {
            let mut text = String::new();
            text_of(&e.children, &mut text);
            if !text.trim().is_empty() {
                out.push_str(&code_span(&text));
            }
            return;
        }
        "math" => {
            let tex = find(&e.children, &|e| {
                e.name == "annotation" && e.attr("encoding").contains("tex")
            });
            if let Some(tex) = tex {
                let mut text = String::new();
                text_of(&tex.children, &mut text);
                let mark = if e.attr("display") == "block" {
                    "$$"
                } else {
                    "$"
                };
                out.push_str(&format!("{mark}{}{mark}", text.trim()));
                return;
            }
        }
        "a" => {
            let mut plain = String::new();
            text_of(&e.children, &mut plain);
            // 見出しに付いている、その見出しへのリンク
            if ["#", "¶", "§"].contains(&plain.trim()) && e.attr("href").contains('#') {
                return;
            }
            let href = web_url(e.attr("href"), true).filter(|_| !style.link);
            if let Some(href) = href {
                let mut text = String::new();
                let inner = Style {
                    link: true,
                    ..style
                };
                inline(&e.children, inner, &mut text);
                let label = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if label.is_empty() {
                    return;
                }
                if text.starts_with(char::is_whitespace) {
                    push_text(out, " ");
                }
                if plain.trim() == e.attr("href").trim() {
                    out.push_str(&href);
                } else {
                    out.push_str(&format!("[{label}]({href})"));
                }
                if text.ends_with(char::is_whitespace) {
                    push_text(out, " ");
                }
                return;
            }
        }
        _ => {}
    }
    let mut inner_style = style;
    let mut marker = String::new();
    if e.bold() && !style.bold {
        inner_style.bold = true;
        marker.push_str("**");
    }
    if e.italic() && !style.italic {
        inner_style.italic = true;
        marker.push('*');
    }
    if e.is(&["del", "s", "strike"]) && !style.strike {
        inner_style.strike = true;
        marker.push_str("~~");
    }
    if e.name == "mark" && !style.mark {
        inner_style.mark = true;
        marker.push_str("==");
    }
    if marker.is_empty() {
        inline(&e.children, inner_style, out);
        return;
    }
    let mut inner = String::new();
    inline(&e.children, inner_style, &mut inner);
    // 囲みは1種類ずつ付ける（`==` などは左右が同じ形）
    let mut parts = Vec::new();
    for m in ["**", "~~", "=="] {
        if marker.contains(m) {
            parts.push(m);
        }
    }
    if e.italic() && !style.italic {
        parts.push("*");
    }
    for m in parts.iter().rev() {
        let mut wrapped = String::new();
        wrap(&mut wrapped, &inner, m);
        inner = wrapped;
    }
    if inner.starts_with(' ') && out.ends_with([' ', '\n']) {
        inner.remove(0);
    }
    out.push_str(&inner);
}

/// ブロックの並び。`inline_run` は、ブロックに入っていない文
struct Blocks {
    done: Vec<String>,
    run: String,
    /// 直前のものが、Word の箇条書きの項目か
    word_list: bool,
}

impl Blocks {
    fn flush(&mut self) {
        let run = std::mem::take(&mut self.run);
        let lines: Vec<String> = run.trim().lines().map(|l| escape_start(l.trim())).collect();
        // `<br><br>` は段落の区切り
        let text = lines.join("\n");
        for part in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
            self.done.push(part.to_string());
        }
    }

    fn add(&mut self, nodes: &[Node], style: Style) {
        for n in nodes {
            match n {
                Node::Text(t) => push_text(&mut self.run, &escape(t, style.link)),
                Node::Element(e) if e.hidden() => {}
                Node::Element(e) => self.element(e, style),
            }
        }
    }

    fn element(&mut self, e: &Element, style: Style) {
        if !e.is_block() {
            // `<a><div>…</div></a>` や Google ドキュメントの `<b>` のように、中にブロックがある
            let blocks = !e.is(&["a", "code", "kbd", "math"])
                && find(&e.children, &|c| c.is_block()).is_some();
            if blocks {
                self.add(&e.children, style);
            } else {
                inline_element(e, style, &mut self.run);
            }
            return;
        }
        self.flush();
        if let Some(prefix) = word_item(e) {
            let mut text = String::new();
            inline(&e.children, style, &mut text);
            let item = format!(
                "{prefix}{}",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            );
            match self.done.last_mut().filter(|_| self.word_list) {
                Some(last) => *last = format!("{last}\n{item}"),
                None => self.done.push(item),
            }
            self.word_list = true;
            return;
        }
        self.word_list = false;
        if let Some(level) = heading_level(&e.name) {
            let mut text = String::new();
            let inner = Style {
                bold: true,
                ..style
            };
            inline(&e.children, inner, &mut text);
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !text.is_empty() {
                self.done.push(format!("{} {text}", "#".repeat(level)));
            }
            return;
        }
        match e.name.as_str() {
            "hr" => self.done.push("---".into()),
            "pre" => self.done.push(code_block(e)),
            "ul" | "ol" => self.done.extend(list(e, style)),
            "blockquote" => {
                let inner = render(&e.children, style);
                if !inner.is_empty() {
                    let lines: Vec<String> = inner
                        .lines()
                        .map(|l| format!("> {l}").trim_end().to_string())
                        .collect();
                    self.done.push(lines.join("\n"));
                }
            }
            "table" => match table_rows(e, style) {
                Some(rows) => self.done.push(table::from_rows(rows)),
                // 見た目のための表は、中身だけを取り出す
                None => self.add(&e.children, style),
            },
            _ => self.add(&e.children, style),
        }
        self.flush();
    }
}

/// Word の箇条書きは `<p style='mso-list:l0 level1 lfo1'>` という段落で届く。その行の先頭に付ける記号
fn word_item(e: &Element) -> Option<String> {
    let list = e.style("mso-list");
    let level: usize = list.split("level").nth(1)?.chars().next()?.to_digit(10)? as usize;
    let mark = find(&e.children, &|c| c.style("mso-list") == "ignore")?;
    let mut text = String::new();
    text_of(&mark.children, &mut text);
    let number: String = text
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let mark = if number.is_empty() {
        "- ".to_string()
    } else {
        format!("{number}. ")
    };
    Some(format!("{}{mark}", "    ".repeat(level.clamp(1, 9) - 1)))
}

fn blocks(nodes: &[Node], style: Style) -> Vec<String> {
    let mut b = Blocks {
        done: Vec::new(),
        run: String::new(),
        word_list: false,
    };
    b.add(nodes, style);
    b.flush();
    b.done
}

fn render(nodes: &[Node], style: Style) -> String {
    blocks(nodes, style).join("\n\n")
}

fn code_block(e: &Element) -> String {
    let mut text = String::new();
    text_of(&e.children, &mut text);
    let text = text.replace('\u{a0}', " ");
    let text = text.trim_matches('\n').trim_end();
    let class = |e: &Element| {
        e.attr("class")
            .split_whitespace()
            .find_map(|c| {
                c.strip_prefix("language-")
                    .or_else(|| c.strip_prefix("lang-"))
                    .or_else(|| c.strip_prefix("highlight-source-"))
            })
            .map(str::to_string)
    };
    let lang = class(e)
        .or_else(|| find(&e.children, &|c| class(c).is_some()).and_then(class))
        .filter(|l| {
            l.chars()
                .all(|c| c.is_alphanumeric() || "+-_#.".contains(c))
        })
        .unwrap_or_default();
    let longest = text
        .lines()
        .map(|l| l.trim_start().bytes().take_while(|b| *b == b'`').count())
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{lang}\n{text}\n{fence}")
}

fn list(e: &Element, style: Style) -> Option<String> {
    let mut number: usize = e.attr("start").parse().unwrap_or(1);
    let mut out: Vec<String> = Vec::new();
    for n in &e.children {
        let Node::Element(item) = n else { continue };
        if item.is(&["ul", "ol"]) {
            // `<ul><li>a</li><ul>…</ul></ul>` のように、項目の外に置かれた入れ子（Word など）
            if let Some(inner) = list(item, style) {
                out.push(indent(&inner, true));
            }
            continue;
        }
        if item.hidden() || !item.is(&["li"]) {
            continue;
        }
        let parts = blocks(&item.children, style);
        let marker = if e.name == "ol" {
            number += 1;
            format!("{}. ", number - 1)
        } else {
            "- ".to_string()
        };
        let mut text = String::new();
        for (i, part) in parts.iter().enumerate() {
            if i == 0 {
                text = indent(part, false);
                continue;
            }
            // 入れ子のリストは、空行を空けずに続ける
            let nested = is_list(part);
            text.push_str(if nested { "\n" } else { "\n\n" });
            text.push_str(&indent(part, true));
        }
        out.push(format!("{marker}{text}").trim_end().to_string());
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

fn is_list(block: &str) -> bool {
    let digits = block.bytes().take_while(u8::is_ascii_digit).count();
    block.starts_with("- ") || (digits > 0 && block[digits..].starts_with(". "))
}

/// 項目の中身を字下げする。`first` が偽なら、最初の行はそのまま
fn indent(text: &str, first: bool) -> String {
    let lines = text.lines().enumerate().map(|(i, l)| {
        if l.is_empty() || (i == 0 && !first) {
            l.to_string()
        } else {
            format!("    {l}")
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// 表の中身。1列だけの表・表の中の表・ブロックの入った表は、見た目のためのものとみなす
fn table_rows(e: &Element, style: Style) -> Option<Vec<Vec<String>>> {
    fn rows<'a>(nodes: &'a [Node], out: &mut Vec<&'a Element>) {
        for n in nodes {
            if let Node::Element(e) = n {
                match e.name.as_str() {
                    "tr" => out.push(e),
                    "tbody" | "thead" | "tfoot" => rows(&e.children, out),
                    _ => {}
                }
            }
        }
    }
    let inner = |c: &Element| c.is(&["table", "pre", "ul", "ol", "blockquote"]) || c.is_heading();
    if find(&e.children, &inner).is_some() {
        return None;
    }
    let mut trs = Vec::new();
    rows(&e.children, &mut trs);
    let mut out: Vec<Vec<String>> = Vec::new();
    for tr in trs {
        let mut row = Vec::new();
        for n in &tr.children {
            let Node::Element(cell) = n else { continue };
            if !cell.is(&["td", "th"]) {
                continue;
            }
            let style = Style {
                bold: style.bold || cell.name == "th",
                ..style
            };
            let text = blocks(&cell.children, style).join("\n");
            row.push(text.replace('|', "\\|").replace('\n', "<br>"));
            let span: usize = cell.attr("colspan").parse().unwrap_or(1);
            row.extend((1..span.min(100)).map(|_| String::new()));
        }
        if !row.is_empty() {
            out.push(row);
        }
    }
    let columns = out.iter().map(Vec::len).max()?;
    if columns < 2 {
        return None;
    }
    for row in &mut out {
        row.resize(columns, String::new());
    }
    Some(out)
}

/// 文字だけの貼り付けと違いが出るものがあるか
fn is_rich(nodes: &[Node]) -> bool {
    find(nodes, &|e| {
        !e.hidden()
            && (e.is_heading()
                || e.bold()
                || e.italic()
                || e.is(&[
                    "ul",
                    "ol",
                    "table",
                    "blockquote",
                    "pre",
                    "code",
                    "math",
                    "del",
                    "s",
                    "mark",
                    "hr",
                ])
                || (e.name == "a" && web_url(e.attr("href"), true).is_some())
                || (e.name == "img" && web_url(e.attr("src"), false).is_some()))
    })
    .is_some()
}

/// コードのエディタからのコピーか。色を付けるための HTML なので、文字のまま貼り付ける
fn from_code_editor(nodes: &[Node]) -> bool {
    let mono = |e: &Element| {
        let font = e.style("font-family");
        font.contains("mono") || font.contains("consolas") || font.contains("menlo")
    };
    let visible: Vec<&Node> = nodes
        .iter()
        .filter(|n| match n {
            Node::Text(t) => !t.trim().is_empty(),
            Node::Element(e) => !e.hidden(),
        })
        .collect();
    match visible.as_slice() {
        [Node::Element(e)] if e.is(&["html", "body"]) => from_code_editor(&e.children),
        [Node::Element(e)] => {
            e.name == "pre"
                || (e.name == "div" && mono(e) && e.style("white-space").contains("pre"))
        }
        _ => false,
    }
}

/// 表計算ソフトからのコピーか。タブ区切りの文字のほうが、そのまま表にできる
fn from_spreadsheet(html: &str) -> bool {
    let end = (0..=html.len().min(4000))
        .rev()
        .find(|&i| html.is_char_boundary(i));
    let head = html[..end.unwrap_or(0)].to_ascii_lowercase();
    head.contains("office:excel")
        || head.contains("google-sheets-html-origin")
        || (head.contains("libreoffice") && head.contains("<table"))
}

/// HTML と文字が、同じコピーのものか。別々の仕組みで読むので、食い違っていれば文字のほうを使う
fn same_content(nodes: &[Node], plain: &str) -> bool {
    let mut text = String::new();
    text_of(nodes, &mut text);
    // 数字は、箇条書きの番号が文字の側だけにあることがあるので、後回しにする
    let squeeze =
        |s: &str, test: fn(char) -> bool| -> String { s.chars().filter(|c| test(*c)).collect() };
    let mut pair = (
        squeeze(&text, char::is_alphabetic),
        squeeze(plain, char::is_alphabetic),
    );
    if pair.0.is_empty() {
        pair = (
            squeeze(&text, char::is_alphanumeric),
            squeeze(plain, char::is_alphanumeric),
        );
    }
    let (text, plain) = pair;
    // 少しの違いは許す（最初のほうを、数文字ずつ探す）
    let chars: Vec<char> = text.chars().take(400).collect();
    let mut found = 0;
    let mut total = 0;
    for piece in chars.chunks(4) {
        total += 1;
        if plain.contains(&piece.iter().collect::<String>()) {
            found += 1;
        }
    }
    total > 0 && found * 10 >= total * 6
}

/// クリップボードの HTML を Markdown にする。`plain` は、同じコピーの文字。
/// 飾りの無いもの・コードのエディタからのもの・`plain` と食い違うものは None（文字のまま貼り付ける）
pub fn to_markdown(html: &str, plain: &str) -> Option<String> {
    if html.len() > MAX_BYTES || from_spreadsheet(html) {
        return None;
    }
    let nodes = parse(html);
    if !is_rich(&nodes) || from_code_editor(&nodes) || !same_content(&nodes, plain) {
        return None;
    }
    let out = render(&nodes, Style::default());
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        render(&parse(html), Style::default())
    }

    #[test]
    fn blocks_and_inline() {
        assert_eq!(
            md("<meta charset=utf-8><h2>見出し <b>太</b></h2>\n<p>一 <strong>太字 </strong>と<em>斜体</em>、\
                <a href=\"https://a.jp/x_(y)\">リンク</a>。<br>次の行</p><hr><p>二</p>"),
            "## 見出し 太\n\n一 **太字** と*斜体*、[リンク](https://a.jp/x_%28y%29)。\n次の行\n\n---\n\n二"
        );
        assert_eq!(
            md("<blockquote><p>a</p><p>b</p></blockquote><pre><code class=\"language-rust\">fn a() {\n  1 &lt; 2\n}\n</code></pre>"),
            "> a\n>\n> b\n\n```rust\nfn a() {\n  1 < 2\n}\n```"
        );
        assert_eq!(
            md("<p>a <code>x`y</code> <del>z</del> <mark>m</mark></p>"),
            "a ``x`y`` ~~z~~ ==m=="
        );
        assert_eq!(
            md("<b><i>x</i></b><img src=https://a.jp/i.png alt='図'>"),
            "***x***![図](https://a.jp/i.png)"
        );
    }

    #[test]
    fn lists() {
        assert_eq!(
            md("<ul><li>a<ul><li>b</li></ul></li><li><p>c</p><p>d</p></li></ul>"),
            "- a\n    - b\n- c\n\n    d"
        );
        assert_eq!(md("<ol start=3><li>a<li>b</ol>"), "3. a\n4. b");
        assert_eq!(
            md("<ul><li><input type=checkbox checked>済</li><li><input type=checkbox> 未</li></ul>"),
            "- [x] 済\n- [ ] 未"
        );
    }

    #[test]
    fn tables() {
        let t = "<table><thead><tr><th>名</th><th>値</th></tr></thead>\
                 <tbody><tr><td>a|b</td><td><b>1</b><br>2</td></tr></tbody></table>";
        let out = md(t);
        assert!(out.contains("a\\|b") && out.contains("**1**<br>2"), "{out}");
        assert!(out.lines().nth(1).unwrap().starts_with("| ---"), "{out}");
        // 見た目のための表
        assert_eq!(
            md("<table><tr><td><p>a</p><p>b</p></td></tr></table>"),
            "a\n\nb"
        );
    }

    #[test]
    fn unsafe_and_invisible_parts_are_dropped() {
        assert_eq!(
            md(
                "<style>p{}</style><p>a<script>if (1<2) alert('</p>')</script>\
                <a href=\"javascript:alert(1)\">b</a><img src=\"data:image/png;base64,AA\">\
                <img src='file:///etc/x'><span style='display: none'>c</span></p>"
            ),
            "ab"
        );
    }

    #[test]
    fn marks_in_plain_text_stay_as_text() {
        assert_eq!(
            md("<p>1. a*b* _c_ snake_case 2 * 3 [[x]] &lt;b&gt;</p>"),
            "1\\. a\\*b\\* \\_c\\_ snake_case 2 * 3 \\[[x]] \\<b>"
        );
        assert_eq!(md("<p># a</p><p>- b</p><p>#c</p>"), "\\# a\n\n\\- b\n\n#c");
    }

    #[test]
    fn word_lists() {
        let item = |level: u8, mark: &str, text: &str| {
            format!("<p class=MsoListParagraph style='mso-list:l0 level{level} lfo1'><![if !supportLists]>\
                <span lang=EN-US style='font-family:Symbol'><span style='mso-list:Ignore'>{mark}<span>&nbsp; </span></span></span>\
                <![endif]>{text}<o:p></o:p></p>\n")
        };
        let html = format!(
            "<p>前</p>{}{}{}<p>後</p>",
            item(1, "·", "a"),
            item(2, "·", "<b>b</b>"),
            item(1, "2.", "c")
        );
        assert_eq!(md(&html), "前\n\n- a\n    - **b**\n2. c\n\n後");
    }

    #[test]
    fn google_docs_and_math() {
        assert_eq!(
            md("<b style=\"font-weight:normal;\" id=\"docs-internal-guid-1\"><p><span style=\"font-weight:400\">a </span>\
                <span style=\"font-weight:700\">b</span></p></b>"),
            "a **b**"
        );
        assert_eq!(
            md("<p>式 <span class=katex><span class=katex-mathml><math><semantics><mrow>x</mrow>\
                <annotation encoding=\"application/x-tex\">x^2</annotation></semantics></math></span>\
                <span class=katex-html>x2</span></span></p>"),
            "式 $x^2$"
        );
    }

    #[test]
    fn converts_only_when_it_helps() {
        let link = "<a href='https://a.jp'>ページの名前</a>";
        assert_eq!(
            to_markdown(link, "ページの名前").as_deref(),
            Some("[ページの名前](https://a.jp)")
        );
        // 別のコピーの残り
        assert_eq!(to_markdown(link, "まったく違う文字"), None);
        let excel =
            "<html xmlns:x='urn:schemas-microsoft-com:office:excel'><table><tr><td>a<td>b</table>";
        assert_eq!(to_markdown(excel, "a\tb"), None);
        assert_eq!(to_markdown("<div>ただの文</div>", "ただの文"), None);
        let code = "<div style=\"font-family: 'Fira Code', monospace; white-space: pre;\"><span style='font-weight: bold'># a</span></div>";
        assert_eq!(to_markdown(code, "# a"), None);
        assert_eq!(
            to_markdown("<html><body><pre>x = 1</pre></body></html>", "x = 1"),
            None
        );
        // 番号が文字の側だけにある
        let list = "<ol><li>りんご</li><li>みかん</li></ol>";
        assert!(to_markdown(list, " 1. りんご\n 2. みかん").is_some());
    }

    #[test]
    fn broken_html_does_not_panic() {
        for s in [
            "<",
            "<a",
            "<a href=",
            "<a href='",
            "</",
            "</x",
            "<!--",
            "&",
            "&#x;",
            "&#0;",
            "a<b",
            "<p",
            "< p>",
            "<é>",
            "<a é='あ'>い",
            "<script>",
        ] {
            md(s);
        }
        md(&"<div>".repeat(20_000));
        md(&"<ul><li>".repeat(10_000));
        assert_eq!(md("1 < 2 & 3"), "1 < 2 & 3");
    }
}
