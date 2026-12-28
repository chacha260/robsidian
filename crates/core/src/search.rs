//! ノート名のあいまい検索と、本文の全文検索。
//!
//! 本文はすべてメモリ上にあるので、全文検索はディスクI/Oなしで全コア並列に走る。

use crate::task::Task;
use crate::vault::Vault;
use chrono::NaiveDate;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct LineHit {
    /// 0始まりの行番号
    pub line: usize,
    pub text: String,
    /// `text` の中で、検索語に一致したところ（バイト範囲。位置の順で、重ならない）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<(usize, usize)>,
}

/// `text` の中で、どれかの正規表現に一致したところ（位置の順。重なったものはつなげる）
fn match_ranges(text: &str, terms: &[&Regex]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = terms
        .iter()
        .flat_map(|re| re.find_iter(text).map(|m| (m.start(), m.end())))
        .filter(|(a, b)| b > a)
        .collect();
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct NoteHit {
    pub path: String,
    pub score: u32,
    pub lines: Vec<LineHit>,
}

/// ノートのパスをあいまい検索する（クイックスイッチャー用）。
/// クエリが空のときは更新が新しい順に返す。
pub fn fuzzy(vault: &Vault, query: &str, limit: usize) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() {
        let mut notes: Vec<_> = vault.notes().collect();
        notes.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.path.cmp(&b.path)));
        return notes
            .into_iter()
            .take(limit)
            .map(|n| n.path.clone())
            .collect();
    }
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut scored: Vec<(u32, &str)> = Vec::new();
    for note in vault.notes() {
        let hay = note.path.strip_suffix(".md").unwrap_or(&note.path);
        let path_score = pattern.score(Utf32Str::new(hay, &mut buf), &mut matcher);
        // ファイル名そのものに当たる候補を、フォルダ名に当たる候補より上に出す
        let name_score = pattern
            .score(Utf32Str::new(&note.name, &mut buf), &mut matcher)
            .map(|s| s * 2);
        let alias_score = note
            .parsed
            .aliases
            .iter()
            .filter_map(|a| pattern.score(Utf32Str::new(a, &mut buf), &mut matcher))
            .max();
        if let Some(score) = [path_score, name_score, alias_score]
            .into_iter()
            .flatten()
            .max()
        {
            scored.push((score, &note.path));
        }
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.len().cmp(&b.1.len()))
            .then_with(|| a.1.cmp(b.1))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, p)| p.to_string())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskFilter {
    Todo,
    Done,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DueFilter {
    Overdue,
    Today,
    /// 今日から7日以内（期限切れを含む）
    Week,
    None,
    Some,
    Before(NaiveDate, bool),
    After(NaiveDate, bool),
    On(NaiveDate),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Score,
    Name,
    Path,
    /// 更新が新しい順
    Mtime,
    Due,
    /// 優先度の高い順（同じなら期日順）
    Priority,
}

/// 条件の対象を絞る書き方（`file:` `line:(…)` など）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// ファイル名（フォルダは含まない）
    File,
    Path,
    /// 本文だけ（ノートの名前は見ない）
    Content,
    /// 同じ行にある
    Line,
    /// 同じブロック（段落・リストの項目など）にある
    Block,
    /// 同じ見出しの下にある（次の見出しまで）
    Section,
}

/// 検索条件の木
#[derive(Debug)]
enum Node {
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    /// 語・フレーズ・正規表現
    Term(Regex),
    Tag(String),
    /// `[キー:値]` / `[キー]`（frontmatterのプロパティ。値は部分一致、大文字小文字は区別しない）
    Prop(String, Option<String>),
    Task(TaskFilter),
    Due(DueFilter),
    /// `priority:high` など（どれかに当てはまる。None は指定なし）
    Priority(Vec<Option<crate::task::Priority>>),
    In(Scope, Box<Node>),
}

impl Node {
    fn any(&self, f: &dyn Fn(&Node) -> bool) -> bool {
        f(self)
            || match self {
                Node::And(v) | Node::Or(v) => v.iter().any(|n| n.any(f)),
                Node::Not(n) | Node::In(_, n) => n.any(f),
                _ => false,
            }
    }

    /// 一致した所に色を付ける語（除外の語と、ファイル名・パスの語は入れない）
    fn marks<'a>(&'a self, out: &mut Vec<&'a Regex>) {
        match self {
            Node::Term(re) => out.push(re),
            Node::And(v) | Node::Or(v) => v.iter().for_each(|n| n.marks(out)),
            Node::In(Scope::File | Scope::Path, _) => {}
            Node::In(_, n) => n.marks(out),
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct Query {
    /// 条件が無ければ None（`sort:` だけなら、すべてのノート）
    root: Option<Node>,
    sort: Option<Sort>,
    limit: Option<usize>,
    /// 解釈できなかった条件（呼び出し側で知らせる）
    errors: Vec<String>,
}

impl Query {
    fn is_empty(&self) -> bool {
        self.root.is_none() && self.sort.is_none()
    }

    fn tasks_mode(&self) -> bool {
        self.root.as_ref().is_some_and(|r| {
            r.any(&|n| matches!(n, Node::Task(_) | Node::Due(_) | Node::Priority(_)))
        })
    }
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

fn parse_due(v: &str) -> Option<DueFilter> {
    Some(match v {
        "overdue" => DueFilter::Overdue,
        "today" => DueFilter::Today,
        "week" => DueFilter::Week,
        "none" => DueFilter::None,
        "any" | "some" => DueFilter::Some,
        _ => {
            if let Some(d) = v.strip_prefix("<=") {
                DueFilter::Before(parse_date(d)?, true)
            } else if let Some(d) = v.strip_prefix('<') {
                DueFilter::Before(parse_date(d)?, false)
            } else if let Some(d) = v.strip_prefix(">=") {
                DueFilter::After(parse_date(d)?, true)
            } else if let Some(d) = v.strip_prefix('>') {
                DueFilter::After(parse_date(d)?, false)
            } else {
                DueFilter::On(parse_date(v)?)
            }
        }
    })
}

/// 検索条件を読む。空白区切りは「すべてに当てはまる」。
///
/// - `語`・`"フレーズ"`・`/正規表現/`、`-条件` で除外、`A OR B`、`( )` でまとめる
/// - `tag:名前`、`[キー:値]`、`path:` `file:` `content:` `line:` `block:` `section:`（後ろに語か `( )`）
/// - `task:todo|done|any`、`due:overdue|today|week|none|any|<日付|<=日付|>日付|日付`、
///   `priority:highest|high|medium|low|lowest|none`
/// - `sort:score|name|path|mtime|due|priority`、`limit:件数`（書く場所を問わず、全体に効く）
fn parse_query(query: &str) -> Query {
    let mut p = QueryParser {
        rest: query,
        depth: 0,
        q: Query::default(),
    };
    let root = p.any_of();
    Query { root, ..p.q }
}

/// 大文字と小文字を区別しない、文字のとおりの一致
fn literal(s: &str) -> Regex {
    RegexBuilder::new(&regex::escape(s))
        .case_insensitive(true)
        .size_limit(usize::MAX)
        .build()
        .expect("escaped")
}

struct QueryParser<'a> {
    rest: &'a str,
    /// 開いているかっこの数
    depth: usize,
    q: Query,
}

impl QueryParser<'_> {
    /// `A OR B OR …`
    fn any_of(&mut self) -> Option<Node> {
        let mut parts: Vec<Node> = Vec::new();
        loop {
            parts.extend(self.all_of());
            if !self.eat_or() {
                break;
            }
        }
        match parts.len() {
            0 | 1 => parts.pop(),
            _ => Some(Node::Or(parts)),
        }
    }

    /// 空白で区切った条件（`OR`・閉じかっこ・最後まで）
    fn all_of(&mut self) -> Option<Node> {
        let mut parts: Vec<Node> = Vec::new();
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.is_empty() || self.closes() || self.at_or() {
                break;
            }
            match self.one() {
                // 並べた `priority:` は、どれかに当てはまればよい
                Some(Node::Priority(p)) => {
                    let found = parts.iter_mut().find_map(|n| match n {
                        Node::Priority(v) => Some(v),
                        _ => None,
                    });
                    match found {
                        Some(v) => v.extend(p),
                        None => parts.push(Node::Priority(p)),
                    }
                }
                Some(n) => parts.push(n),
                None => {}
            }
        }
        match parts.len() {
            0 | 1 => parts.pop(),
            _ => Some(Node::And(parts)),
        }
    }

    fn closes(&self) -> bool {
        self.depth > 0 && self.rest.starts_with(')')
    }

    fn at_or(&self) -> bool {
        self.rest
            .strip_prefix("OR")
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t', '\n', '\u{3000}', '(', ')']))
    }

    fn eat_or(&mut self) -> bool {
        self.rest = self.rest.trim_start();
        let found = self.at_or();
        if found {
            self.rest = &self.rest[2..];
        }
        found
    }

    /// 1つの条件（`-` の付いたものを含む）
    fn one(&mut self) -> Option<Node> {
        if let Some(r) = self.rest.strip_prefix('-') {
            if !r.is_empty() && !r.starts_with(char::is_whitespace) {
                self.rest = r;
                return self.one().map(|n| Node::Not(Box::new(n)));
            }
        }
        for (key, scope) in [
            ("file:", Scope::File),
            ("path:", Scope::Path),
            ("content:", Scope::Content),
            ("line:", Scope::Line),
            ("block:", Scope::Block),
            ("section:", Scope::Section),
        ] {
            if let Some(r) = self.rest.strip_prefix(key) {
                self.rest = r;
                return self.value().map(|n| Node::In(scope, Box::new(n)));
            }
        }
        if self.rest.starts_with('[') {
            if let Some(end) = self.rest.find(']') {
                let inner = self.rest[1..end].replace('"', "");
                let after = &self.rest[end + 1..];
                // `[a]b` のような、後ろに文字が続くものは、ただの語とみなす
                if after.is_empty() || after.starts_with(|c: char| c.is_whitespace() || c == ')') {
                    self.rest = after;
                    return self.prop(&inner);
                }
            }
        }
        self.value_or_condition()
    }

    fn prop(&mut self, inner: &str) -> Option<Node> {
        let (k, v) = match inner.split_once(':') {
            Some((k, v)) => (
                k.trim(),
                Some(v.trim().to_lowercase()).filter(|v| !v.is_empty()),
            ),
            None => (inner.trim(), None),
        };
        if k.is_empty() {
            self.q.errors.push(format!("[{inner}]"));
            return None;
        }
        Some(Node::Prop(k.to_lowercase(), v))
    }

    /// `file:` などの後ろ: 語・フレーズ・正規表現・かっこ
    fn value(&mut self) -> Option<Node> {
        if self.rest.starts_with('(') {
            return self.group();
        }
        if let Some(found) = self.regex() {
            return found;
        }
        let word = self.word();
        (!word.is_empty()).then(|| Node::Term(literal(&word)))
    }

    fn group(&mut self) -> Option<Node> {
        self.rest = &self.rest[1..];
        self.depth += 1;
        let inner = self.any_of();
        self.depth -= 1;
        match self.rest.strip_prefix(')') {
            Some(r) => self.rest = r,
            None => self.q.errors.push("閉じていない (".into()),
        }
        inner
    }

    /// `/正規表現/`。その形でなければ None、書き間違いなら Some(None)
    fn regex(&mut self) -> Option<Option<Node>> {
        let body = self.rest.strip_prefix('/')?;
        let mut escaped = false;
        let end = body.char_indices().find_map(|(i, c)| {
            let after = &body[i + c.len_utf8()..];
            let ends = c == '/'
                && !escaped
                && (after.is_empty()
                    || after.starts_with(|c: char| c.is_whitespace())
                    || (self.depth > 0 && after.starts_with(')')));
            escaped = c == '\\' && !escaped;
            ends.then_some(i)
        })?;
        if end == 0 {
            return None;
        }
        let src = body[..end].replace("\\/", "/");
        self.rest = &body[end + 1..];
        let re = RegexBuilder::new(&src)
            .case_insensitive(true)
            .multi_line(true)
            .build();
        Some(match re {
            Ok(re) => Some(Node::Term(re)),
            Err(_) => {
                self.q.errors.push(format!("/{src}/"));
                None
            }
        })
    }

    /// 空白か、外側の閉じかっこまで。`"` で囲んだ中の空白とかっこは語に含める
    fn word(&mut self) -> String {
        let mut out = String::new();
        let mut quoted = false;
        // 語の中のかっこ（`f(x)` など）は、対になっている分を語に含める
        let mut inner = 0;
        let mut end = self.rest.len();
        for (i, c) in self.rest.char_indices() {
            match c {
                '"' => {
                    quoted = !quoted;
                    continue;
                }
                c if c.is_whitespace() && !quoted => {
                    end = i;
                    break;
                }
                '(' if !quoted => inner += 1,
                ')' if !quoted && inner > 0 => inner -= 1,
                ')' if !quoted && self.depth > 0 => {
                    end = i;
                    break;
                }
                _ => {}
            }
            out.push(c);
        }
        self.rest = &self.rest[end..];
        out
    }

    fn value_or_condition(&mut self) -> Option<Node> {
        let first = self.rest.chars().next()?;
        if matches!(first, '(' | '/' | '"') {
            return self.value();
        }
        let t = self.word();
        if let Some(tag) = t.strip_prefix("tag:") {
            let tag = tag.trim_start_matches('#').to_lowercase();
            return (!tag.is_empty()).then_some(Node::Tag(tag));
        }
        let mut bad = || {
            self.q.errors.push(t.clone());
            None
        };
        if let Some(v) = t.strip_prefix("task:") {
            return match v {
                "todo" | "open" | "" => Some(Node::Task(TaskFilter::Todo)),
                "done" => Some(Node::Task(TaskFilter::Done)),
                "any" | "all" => Some(Node::Task(TaskFilter::Any)),
                _ => bad(),
            };
        }
        if let Some(v) = t.strip_prefix("due:") {
            return match parse_due(v) {
                Some(d) => Some(Node::Due(d)),
                None => bad(),
            };
        }
        if let Some(v) = t.strip_prefix("priority:") {
            use crate::task::Priority;
            let p = match v {
                "highest" | "最高" => Some(Priority::Highest),
                "high" | "高" => Some(Priority::High),
                "medium" | "中" => Some(Priority::Medium),
                "low" | "低" => Some(Priority::Low),
                "lowest" | "最低" => Some(Priority::Lowest),
                "none" | "なし" => None,
                _ => return bad(),
            };
            return Some(Node::Priority(vec![p]));
        }
        if let Some(v) = t.strip_prefix("sort:") {
            self.q.sort = Some(match v {
                "score" => Sort::Score,
                "name" => Sort::Name,
                "path" => Sort::Path,
                "mtime" | "modified" | "updated" => Sort::Mtime,
                "due" => Sort::Due,
                "priority" => Sort::Priority,
                _ => return bad(),
            });
            return None;
        }
        if let Some(v) = t.strip_prefix("limit:") {
            match v.parse() {
                Ok(n) => self.q.limit = Some(n),
                Err(_) => return bad(),
            }
            return None;
        }
        (!t.is_empty()).then(|| Node::Term(literal(&t)))
    }
}

/// 条件を当てはめる相手
#[derive(Clone, Copy)]
struct Target<'a> {
    note: &'a crate::vault::Note,
    /// 語を探す文
    text: &'a str,
    /// ノート全体を見ているか（語はノートの名前にも当たり、タグは索引を使う）
    whole: bool,
    /// タスクの条件を当てはめるタスク
    task: Option<&'a Task>,
    today: NaiveDate,
}

fn has_tag(tags: &[String], want: &str) -> bool {
    // `tag:a` は子タグ `a/b` にも一致させる
    tags.iter().any(|t| {
        let t = t.to_lowercase();
        t == want || t.strip_prefix(want).is_some_and(|r| r.starts_with('/'))
    })
}

fn has_prop(text: &str, key: &str, want: Option<&str>) -> bool {
    let props = crate::props::read(text).unwrap_or_default();
    props.iter().any(|p| {
        if p.key.to_lowercase() != key {
            return false;
        }
        let Some(want) = want else { return true };
        match &p.value {
            crate::props::Value::Text(t) => t.to_lowercase().contains(want),
            crate::props::Value::List(items) => {
                items.iter().any(|i| i.to_lowercase().contains(want))
            }
            crate::props::Value::Raw(r) => r.to_lowercase().contains(want),
        }
    })
}

/// `line:` などの対象ごとの、行の範囲（0始まり）
fn parts(scope: Scope, note: &crate::vault::Note) -> Vec<std::ops::Range<usize>> {
    let count = note.text.lines().count();
    match scope {
        Scope::Line => (0..count).map(|i| i..i + 1).collect(),
        Scope::Block => crate::block::blocks(&note.text)
            .into_iter()
            .map(|b| b.lines)
            .collect(),
        _ => {
            let mut cuts: Vec<usize> = vec![0];
            cuts.extend(note.parsed.headings.iter().map(|h| h.line));
            cuts.push(count);
            cuts.dedup();
            cuts.windows(2).map(|w| w[0]..w[1]).collect()
        }
    }
}

/// 行の範囲を、本文の一部として取り出すための、行の先頭のバイト位置（最後に本文の長さ）
fn line_starts(text: &str) -> Vec<usize> {
    let mut at = 0;
    let mut out = vec![0];
    for l in text.split_inclusive('\n') {
        at += l.len();
        out.push(at);
    }
    out
}

impl Node {
    /// 当てはまれば点数（一致した語の数。名前への一致は重く数える）
    fn eval(&self, t: Target) -> Option<u32> {
        let yes = |ok: bool| ok.then_some(0);
        match self {
            Node::And(v) => v.iter().try_fold(0, |sum, n| Some(sum + n.eval(t)?)),
            Node::Or(v) => v.iter().filter_map(|n| n.eval(t)).reduce(|a, b| a + b),
            Node::Not(n) => yes(n.eval(t).is_none()),
            Node::Term(re) => {
                let in_name = t.whole && re.is_match(&t.note.name);
                let count = re.find_iter(t.text).take(50).count() as u32;
                (in_name || count > 0).then_some(count + if in_name { 100 } else { 0 })
            }
            Node::Tag(want) => yes(if t.whole || t.task.is_some() {
                has_tag(&t.note.parsed.tags, want)
            } else {
                has_tag(&crate::parse::parse(t.text).tags, want)
            }),
            Node::Prop(key, want) => yes(has_prop(&t.note.text, key, want.as_deref())),
            Node::Task(f) => yes(t.task.is_some_and(|task| match f {
                TaskFilter::Todo => !task.done(),
                TaskFilter::Done => task.done(),
                TaskFilter::Any => true,
            })),
            Node::Due(f) => yes(t.task.is_some_and(|task| due_matches(*f, task, t.today))),
            Node::Priority(p) => yes(t.task.is_some_and(|task| p.contains(&task.priority))),
            Node::In(scope, n) => {
                let on = |text| Target {
                    text,
                    whole: false,
                    ..t
                };
                match scope {
                    Scope::File => n.eval(on(crate::vault::file_name(&t.note.path))),
                    Scope::Path => n.eval(on(&t.note.path)),
                    // タスクを探しているときは、そのタスクの文
                    Scope::Content => n.eval(on(t.text)),
                    Scope::Line if t.task.is_some() => n.eval(on(t.text)),
                    _ => {
                        let starts = line_starts(&t.note.text);
                        parts(*scope, t.note)
                            .into_iter()
                            .filter(|r| t.task.is_none_or(|task| r.contains(&task.line)))
                            .filter_map(|r| {
                                n.eval(on(&t.note.text[starts[r.start]..starts[r.end]]))
                            })
                            .reduce(|a, b| a + b)
                    }
                }
            }
        }
    }

    /// 結果に見せる行を集める。`range` は見る行の範囲
    fn hit_lines(
        &self,
        t: Target,
        lines: &[&str],
        range: std::ops::Range<usize>,
        out: &mut std::collections::BTreeSet<usize>,
    ) {
        match self {
            Node::And(v) | Node::Or(v) => {
                for n in v {
                    n.hit_lines(t, lines, range.clone(), out);
                }
            }
            Node::Term(re) => out.extend(range.filter(|&i| re.is_match(lines[i]))),
            Node::In(Scope::Content, n) => n.hit_lines(t, lines, range, out),
            Node::In(scope @ (Scope::Line | Scope::Block | Scope::Section), n) => {
                let starts = line_starts(&t.note.text);
                for r in parts(*scope, t.note) {
                    let part = Target {
                        text: &t.note.text[starts[r.start]..starts[r.end]],
                        whole: false,
                        ..t
                    };
                    if n.eval(part).is_none() {
                        continue;
                    }
                    if *scope == Scope::Line {
                        out.insert(r.start);
                    } else {
                        n.hit_lines(part, lines, r, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// 見つかったタスク。
#[derive(Debug, Clone, Serialize)]
pub struct TaskHit {
    pub path: String,
    pub task: Task,
}

/// [`run_query`] の結果。タスクの条件（`task:` / `due:`）があればタスク、無ければノート。
#[derive(Debug, Clone)]
pub enum QueryResult {
    Notes(Vec<NoteHit>),
    Tasks(Vec<TaskHit>),
}

/// 条件の書き間違い（`due:tomorow` など）。
pub fn query_errors(query: &str) -> Vec<String> {
    parse_query(query).errors
}

fn due_matches(f: DueFilter, task: &Task, today: NaiveDate) -> bool {
    let due = task.due;
    match f {
        DueFilter::Overdue => due.is_some_and(|d| d < today) && !task.done(),
        DueFilter::Today => due == Some(today),
        DueFilter::Week => due.is_some_and(|d| d <= today + chrono::Days::new(7)),
        DueFilter::None => due.is_none(),
        DueFilter::Some => due.is_some(),
        DueFilter::Before(x, inclusive) => due.is_some_and(|d| d < x || (inclusive && d == x)),
        DueFilter::After(x, inclusive) => due.is_some_and(|d| d > x || (inclusive && d == x)),
        DueFilter::On(x) => due == Some(x),
    }
}

/// 検索条件を実行する。`today` は期日の判定に使う。
pub fn run_query(vault: &Vault, query: &str, today: NaiveDate) -> QueryResult {
    const MAX_LINES_PER_NOTE: usize = 20;
    let q = parse_query(query);
    if q.is_empty() {
        return QueryResult::Notes(Vec::new());
    }
    let notes: Vec<_> = vault.notes().collect();

    if q.tasks_mode() {
        let root = q.root.as_ref().expect("has a task condition");
        // `task:` が無ければ、未完了のものだけ
        let any_status = root.any(&|n| matches!(n, Node::Task(_)));
        let mut hits: Vec<(u64, TaskHit)> = notes
            .par_iter()
            .flat_map_iter(|note| {
                note.parsed.tasks.iter().filter_map(move |task| {
                    let target = Target {
                        note,
                        text: &task.text,
                        whole: false,
                        task: Some(task),
                        today,
                    };
                    let ok = (any_status || !task.done()) && root.eval(target).is_some();
                    ok.then(|| {
                        let hit = TaskHit {
                            path: note.path.clone(),
                            task: task.clone(),
                        };
                        (note.mtime, hit)
                    })
                })
            })
            .collect();
        match q.sort.unwrap_or(Sort::Due) {
            Sort::Mtime => {
                hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.task.line.cmp(&b.1.task.line)))
            }
            Sort::Name | Sort::Path | Sort::Score => hits.sort_by(|a, b| {
                (a.1.path.as_str(), a.1.task.line).cmp(&(b.1.path.as_str(), b.1.task.line))
            }),
            Sort::Priority => hits.sort_by(|a, b| {
                let key = |h: &TaskHit| {
                    (
                        crate::task::Priority::rank(h.task.priority),
                        h.task.due.is_none(),
                        h.task.due,
                        h.path.clone(),
                        h.task.line,
                    )
                };
                key(&a.1).cmp(&key(&b.1))
            }),
            Sort::Due => hits.sort_by(|a, b| {
                // 期日の無いものは最後
                let key = |h: &TaskHit| {
                    (
                        h.task.due.is_none(),
                        h.task.due,
                        h.path.clone(),
                        h.task.line,
                    )
                };
                key(&a.1).cmp(&key(&b.1))
            }),
        }
        let mut hits: Vec<TaskHit> = hits.into_iter().map(|(_, h)| h).collect();
        if let Some(n) = q.limit {
            hits.truncate(n);
        }
        return QueryResult::Tasks(hits);
    }

    let mut marks = Vec::new();
    if let Some(root) = &q.root {
        root.marks(&mut marks);
    }
    let mut hits: Vec<(u64, String, NoteHit)> = notes
        .par_iter()
        .filter_map(|note| {
            let target = Target {
                note,
                text: &note.text,
                whole: true,
                task: None,
                today,
            };
            let mut score = 1;
            let mut lines = Vec::new();
            if let Some(root) = &q.root {
                score += root.eval(target)?;
                if !marks.is_empty() {
                    let all: Vec<&str> = note.text.lines().collect();
                    let mut found = std::collections::BTreeSet::new();
                    root.hit_lines(target, &all, 0..all.len(), &mut found);
                    lines.extend(found.into_iter().take(MAX_LINES_PER_NOTE).map(|i| {
                        let text = all[i].trim().to_string();
                        LineHit {
                            line: i,
                            matches: match_ranges(&text, &marks),
                            text,
                        }
                    }));
                }
            }
            let hit = NoteHit {
                path: note.path.clone(),
                score,
                lines,
            };
            Some((note.mtime, note.name.to_lowercase(), hit))
        })
        .collect();
    match q.sort.unwrap_or(Sort::Score) {
        Sort::Score | Sort::Due | Sort::Priority => hits.sort_by(|a, b| {
            b.2.score
                .cmp(&a.2.score)
                .then_with(|| a.2.path.cmp(&b.2.path))
        }),
        Sort::Mtime => hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.path.cmp(&b.2.path))),
        Sort::Name => hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.path.cmp(&b.2.path))),
        Sort::Path => hits.sort_by(|a, b| a.2.path.cmp(&b.2.path)),
    }
    let mut hits: Vec<NoteHit> = hits.into_iter().map(|(_, _, h)| h).collect();
    if let Some(n) = q.limit {
        hits.truncate(n);
    }
    QueryResult::Notes(hits)
}

/// 全文検索。すべての条件を満たすノートを返す（既定は関連度の高い順）。
/// タスクの条件があれば、該当するタスクを含むノートを、タスクの行を一致行として返す。
pub fn search(vault: &Vault, query: &str, limit: usize) -> Vec<NoteHit> {
    let today = chrono::Local::now().date_naive();
    let mut hits = match run_query(vault, query, today) {
        QueryResult::Notes(hits) => hits,
        QueryResult::Tasks(tasks) => {
            let mut out: Vec<NoteHit> = Vec::new();
            for t in tasks {
                let line = LineHit {
                    line: t.task.line,
                    text: vault.line(&t.path, t.task.line).to_string(),
                    matches: Vec::new(),
                };
                match out.iter_mut().find(|h| h.path == t.path) {
                    Some(h) => h.lines.push(line),
                    None => out.push(NoteHit {
                        path: t.path,
                        score: 1,
                        lines: vec![line],
                    }),
                }
            }
            out
        }
    };
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("Rust メモ.md", "所有権について\nBorrow checker #lang/rust"),
            ("projects/robsidian.md", "Rust製のノートアプリ\nrust RUST"),
            ("daily/2026-01-01.md", "今日は休み #daily"),
        ];
        for (p, t) in files {
            let abs = dir.path().join(p);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, t).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        (dir, v)
    }

    #[test]
    fn fuzzy_names() {
        let (_d, v) = vault();
        assert_eq!(fuzzy(&v, "robs", 10), ["projects/robsidian.md"]);
        assert_eq!(fuzzy(&v, "メモ", 10), ["Rust メモ.md"]);
        assert_eq!(fuzzy(&v, "", 10).len(), 3);
        assert!(fuzzy(&v, "zzzz", 10).is_empty());
    }

    #[test]
    fn task_queries() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (
                "work/a.md",
                "#project\n- [ ] 予算を出す 📅 2026-01-10\n- [x] 済み 📅 2026-01-01\n- [ ] いつか",
            ),
            (
                "b.md",
                "- [ ] 電話 due:2026-01-05\n- [ ] 予算の相談 due:2026-01-20 ⏫",
            ),
        ];
        for (p, t) in files {
            let abs = dir.path().join(p);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, t).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 1, 8).unwrap();
        let tasks = |q: &str| match run_query(&v, q, today) {
            QueryResult::Tasks(t) => t.into_iter().map(|h| h.task.text).collect::<Vec<_>>(),
            QueryResult::Notes(_) => panic!("expected tasks for {q}"),
        };
        // 既定は未完了だけを、期日の近い順（期日なしは最後）
        assert_eq!(
            tasks("task:todo"),
            ["電話", "予算を出す", "予算の相談", "いつか"]
        );
        assert_eq!(tasks("task:done"), ["済み"]);
        assert_eq!(tasks("due:overdue"), ["電話"]);
        assert_eq!(tasks("due:week"), ["電話", "予算を出す"]);
        assert_eq!(tasks("due:none"), ["いつか"]);
        assert_eq!(tasks("due:<2026-01-11"), ["電話", "予算を出す"]);
        assert_eq!(tasks("task:any due:2026-01-01"), ["済み"]);
        assert_eq!(tasks("task:todo 予算"), ["予算を出す", "予算の相談"]);
        assert_eq!(tasks("task:todo tag:project limit:1"), ["予算を出す"]);
        // 優先度: 指定したものだけ、または優先度の高い順（指定なしは「中」と「低」の間）
        assert_eq!(tasks("priority:high"), ["予算の相談"]);
        assert_eq!(tasks("task:todo sort:priority")[0], "予算の相談");
        assert_eq!(query_errors("priority:urgent"), ["priority:urgent"]);
        assert_eq!(
            query_errors("due:tomorow sort:x task:todo"),
            ["due:tomorow", "sort:x"]
        );

        let notes = |q: &str| match run_query(&v, q, today) {
            QueryResult::Notes(n) => n.into_iter().map(|h| h.path).collect::<Vec<_>>(),
            QueryResult::Tasks(_) => panic!("expected notes"),
        };
        assert_eq!(notes("sort:name"), ["work/a.md", "b.md"]);
        assert!(notes("[status]").is_empty());
        assert_eq!(query_errors("[]"), ["[]"]);
        assert_eq!(notes("sort:path limit:1"), ["b.md"]);
        // 検索欄でタスクの条件を使うと、タスクの行が一致行になる
        let hits = search(&v, "task:todo 予算", 10);
        assert_eq!(hits.len(), 2);
        assert!(hits[0].lines[0].text.contains("予算"));
    }

    #[test]
    fn property_filters() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.md"),
            "---\nstatus: Draft\ntags: [x]\n---\nbody",
        )
        .unwrap();
        fs::write(dir.path().join("b.md"), "---\nstatus: done\n---\nbody").unwrap();
        fs::write(dir.path().join("c.md"), "no props").unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let paths = |q: &str| {
            search(&v, q, 10)
                .into_iter()
                .map(|h| h.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(paths("[status:draft]"), ["a.md"]);
        assert_eq!(paths("[status]"), ["a.md", "b.md"]);
        assert_eq!(paths("[tags:x] body"), ["a.md"]);
        assert!(paths("[status:none]").is_empty());
    }

    #[test]
    fn full_text() {
        let (_d, v) = vault();
        let hits = search(&v, "rust", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, "Rust メモ.md"); // ファイル名一致が上
        assert_eq!(hits[1].lines.len(), 2);
        assert_eq!(search(&v, "rust ノート", 10).len(), 1);
        assert_eq!(search(&v, "\"borrow checker\"", 10).len(), 1);
        assert_eq!(search(&v, "tag:lang", 10)[0].path, "Rust メモ.md");
        assert_eq!(search(&v, "path:daily", 10).len(), 1);
        assert!(search(&v, "  ", 10).is_empty());
    }

    #[test]
    fn line_hits_know_where_they_match() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.md"), "  Rust と rust の話\nほか\n").unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let hits = search(&v, "rust", 10);
        let line = &hits[0].lines[0];
        assert_eq!(line.text, "Rust と rust の話");
        let words: Vec<&str> = line
            .matches
            .iter()
            .map(|&(a, b)| &line.text[a..b])
            .collect();
        assert_eq!(words, ["Rust", "rust"]);
        // 重なる一致はつなげる
        assert_eq!(
            match_ranges(
                "abcd",
                &[&Regex::new("abc").unwrap(), &Regex::new("cd").unwrap()]
            ),
            [(0, 4)]
        );
    }

    #[test]
    fn boolean_queries() {
        let dir = tempfile::tempdir().unwrap();
        for (p, t) in [
            ("犬.md", "# 一\n犬と猫\n鳥 #動物\n# 二\n魚は f(x) です\n"),
            ("b/猫.md", "犬\n\n猫\n魚\n"),
            ("c.md", "鳥 2026-01-05\n- [ ] 魚を買う\n"),
        ] {
            let abs = dir.path().join(p);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, t).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        let paths = |q: &str| {
            assert!(query_errors(q).is_empty(), "{q}");
            let mut p: Vec<_> = search(&v, q, 10).into_iter().map(|h| h.path).collect();
            p.sort();
            p
        };
        assert_eq!(paths("魚 -猫"), ["c.md"]);
        assert_eq!(paths("猫 OR 鳥"), ["b/猫.md", "c.md", "犬.md"]);
        assert_eq!(paths("(猫 OR 鳥) -tag:動物"), ["b/猫.md", "c.md"]);
        assert_eq!(paths("魚 -(猫 OR 買う)"), Vec::<String>::new());
        assert_eq!(paths("鳥 OR 犬 -鳥"), ["b/猫.md", "c.md", "犬.md"]);
        assert_eq!(paths(r"/\d{4}-\d\d/"), ["c.md"]);
        assert_eq!(paths("/^魚/"), ["b/猫.md", "犬.md"]);
        assert_eq!(paths("-/魚/ OR file:c"), ["c.md"]);
        assert_eq!(paths("file:猫"), ["b/猫.md"]);
        assert_eq!(paths("content:猫 -path:b"), ["犬.md"]);
        assert_eq!(paths("line:(犬 猫)"), ["犬.md"]);
        assert_eq!(paths("line:(鳥 tag:動物)"), ["犬.md"]);
        assert_eq!(paths("block:(猫 魚)"), ["b/猫.md"]);
        assert_eq!(paths("section:(犬 魚)"), ["b/猫.md"]);
        assert_eq!(paths("section:(犬 鳥)"), ["犬.md"]);
        // 語の中のかっこと、引用符の中の記号は、文字のまま
        assert_eq!(paths("f(x)"), ["犬.md"]);
        assert_eq!(paths("(f(x) 魚)"), ["犬.md"]);
        assert_eq!(paths("\"OR\""), Vec::<String>::new());
        assert_eq!(paths("\"と猫\""), ["犬.md"]);
        // 除外した語には色を付けない。`line:` は、当てはまった行だけ
        let hits = search(&v, "犬 -買う", 10);
        assert!(hits.iter().all(|h| !h.lines.is_empty()));
        let hits = search(&v, "line:(犬 猫)", 10);
        assert_eq!(hits[0].lines.len(), 1);
        assert_eq!(hits[0].lines[0].matches.len(), 2);
        // タスク
        assert_eq!(paths("task:todo -鳥"), ["c.md"]);
        assert_eq!(paths("-task:done file:c"), ["c.md"]);
        assert_eq!(paths("task:todo section:鳥"), ["c.md"]);
        assert!(paths("task:todo file:猫").is_empty());
        // 書き間違いは知らせて、残りで探す
        assert_eq!(query_errors("(猫"), ["閉じていない ("]);
        assert_eq!(query_errors("/(/ 猫"), ["/(/"]);
        assert_eq!(search(&v, "OR 猫 OR", 10).len(), 2);
        assert_eq!(search(&v, "() 猫", 10).len(), 2);
    }
}
