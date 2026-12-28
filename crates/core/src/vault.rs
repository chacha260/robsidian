//! Vault（ノートフォルダ）のインメモリ索引。
//!
//! 起動時に全ノートを並列に読み込み、リンク・バックリンク・タグを索引化する。
//! 本文もメモリに保持するので、検索やバックリンク表示はディスクI/Oなしで返る。
//! Obsidianのvaultとそのまま互換（`[[wikilink]]`、`#tag`、frontmatter）。

use crate::block;
use crate::encoding;
use crate::history;
use crate::parse::{self, Link, LinkKind, Parsed};
use crate::template;
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct Note {
    /// vaultルートからの相対パス（区切りは常に `/`、拡張子付き）
    pub path: String,
    /// 拡張子を除いたファイル名
    pub name: String,
    pub text: String,
    pub parsed: Parsed,
    /// 最終更新（UNIX秒）
    pub mtime: u64,
    /// UTF-8 でないファイルの、推定した文字コード。`text` はその文字コードで読んだもの。
    /// あるあいだは読み取り専用（[`Vault::write_note`] は断る）
    pub encoding: Option<&'static str>,
}

/// リンクの `#` の後ろ（見出しの指定）の範囲
fn heading_span(text: &str, link: &parse::Link) -> Option<std::ops::Range<usize>> {
    if link.target.is_empty() && link.kind == LinkKind::Markdown {
        // `[文字](#見出し)` は、`#見出し` の全体が範囲になっている
        return Some(link.span.start + 1..link.span.end);
    }
    let rest = &text[link.span.end..];
    let start = rest.find('#')? + 1;
    let ends: &[char] = match link.kind {
        LinkKind::Wiki => &['|', ']', '\n'],
        // `<…>` の中なら、空白も名前のうち
        LinkKind::Markdown if text[..link.span.start].ends_with('<') => &['>', '\n'],
        LinkKind::Markdown => &[')', ' ', '\t', '\n'],
    };
    let len = rest[start..].find(ends)?;
    // 表の中の `[[ノート#見出し\|別名]]`
    let len = rest[start..start + len]
        .strip_suffix('\\')
        .filter(|_| rest[start + len..].starts_with('|'))
        .map_or(len, str::len);
    Some(link.span.end + start..link.span.end + start + len)
}

/// 見出しの指定（`A#B` の入れ子もある）のうち、`index` 番目の見出しを指す所を `new` にする
fn heading_target(
    raw: &str,
    kind: LinkKind,
    headings: &[parse::Heading],
    index: usize,
    new: &str,
) -> String {
    let rename = |part: &str| -> String {
        let plain = match kind {
            LinkKind::Wiki => part.trim().to_string(),
            LinkKind::Markdown => parse::percent_decode(part),
        };
        if plain.starts_with('^') || block::find_heading(headings, &plain) != Some(index) {
            return part.to_string();
        }
        // `#my-heading` のような書き方は、そのままの流儀で書く
        let old = &headings[index].text;
        let slug = plain == parse::slug(&plain)
            && plain.to_lowercase() != old.to_lowercase()
            && !block::heading_key(new).is_empty();
        let text = if slug {
            block::heading_key(new)
        } else {
            block::heading_link(new)
        };
        match kind {
            LinkKind::Wiki => text,
            LinkKind::Markdown => parse::percent_encode_path(&text),
        }
    };
    raw.split('#').map(rename).collect::<Vec<_>>().join("#")
}

/// 移すもの1つ（パスは vault からの相対と、実際の場所）
struct Move {
    old: String,
    new: String,
    from: PathBuf,
    to: PathBuf,
    is_dir: bool,
}

impl Move {
    /// 移した後の `p` のパス（この移動に関わらなければ None）
    fn apply(&self, p: &str) -> Option<String> {
        if p == self.old {
            return Some(self.new.clone());
        }
        let rest = p.strip_prefix(&self.old).filter(|_| self.is_dir)?;
        rest.starts_with('/').then(|| format!("{}{rest}", self.new))
    }
}

/// 複数のノートをまとめて書き換えた結果
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rewritten {
    /// 書き換えたノート
    pub updated: Vec<String>,
    /// 書き換えが要るのに飛ばしたノートと、その理由
    pub skipped: Vec<(String, String)>,
}

/// [`Vault::to_utf8`] の結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    /// 元のファイルの写し
    pub backup: PathBuf,
    /// 元の文字コードとして読んだもの
    pub encoding: String,
    /// 読めずに `�` に置き換えた文字があったか
    pub lossy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Backlink {
    /// リンク元のパス（同じノートからのバックリンクで共有する）
    pub source: std::sync::Arc<str>,
    /// リンクが書かれている行（0始まり）。行の内容は [`Vault::line`] で取れる
    pub line: usize,
}

/// リンクになっていない言及（[`Vault::unlinked_mentions`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mention {
    pub source: String,
    /// 0始まりの行番号
    pub line: usize,
    /// 本文中のバイト範囲
    pub range: std::ops::Range<usize>,
    /// 本文中に書かれていた文字列（大文字小文字は本文のまま）
    pub text: String,
    /// 前後の空白を除いた行
    pub context: String,
    /// `context` の中で言及が始まるバイト位置
    pub column: usize,
}

/// 言及として数えない範囲（既存のリンク全体）。Markdownリンクは `[文字](先)` 全体にする。
fn mention_guard(text: &str, link: &Link) -> std::ops::Range<usize> {
    match link.kind {
        LinkKind::Wiki => link.full.clone(),
        LinkKind::Markdown => {
            let line_start = text[..link.span.start].rfind('\n').map_or(0, |i| i + 1);
            let open = text[line_start..link.span.start]
                .rfind('[')
                .map_or(link.span.start, |i| line_start + i);
            let close = text[link.span.end..]
                .find(')')
                .map_or(link.span.end, |i| link.span.end + i + 1);
            open..close
        }
    }
}

/// 行内のインラインコード（`...`）の範囲。
fn inline_code_ranges(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'`' {
            let n = b[i..].iter().take_while(|&&c| c == b'`').count();
            let ticks = &line[i..i + n];
            if let Some(close) = line[i + n..].find(ticks) {
                out.push(i..i + n + close + n);
                i += n + close + n;
                continue;
            }
            i += n;
            continue;
        }
        i += 1;
    }
    out
}

/// 差し替える前のノートの状態: (別名, (解決できたリンク先, 解決できなかったリンク先))
type OldNote = (Vec<String>, (Vec<String>, Vec<String>));

#[derive(Debug, Default)]
pub struct Vault {
    root: PathBuf,
    notes: BTreeMap<String, Note>,
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
    lower_paths: HashMap<String, String>,
    by_name: HashMap<String, Vec<String>>,
    by_alias: HashMap<String, Vec<String>>,
    file_names: HashMap<String, Vec<String>>,
    backlinks: HashMap<String, Vec<Backlink>>,
    unresolved: BTreeMap<String, Vec<String>>,
    /// 解決できるリンクを1本以上持つノート（自己リンクも含む。孤立ノートの判定用）
    linking: HashSet<String>,
    /// 上書き前の内容をローカル履歴に残す量
    pub history_limits: history::Limits,
}

pub fn is_note_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

fn strip_note_ext(path: &str) -> &str {
    let lower = path.to_lowercase();
    if lower.ends_with(".md") {
        &path[..path.len() - 3]
    } else if lower.ends_with(".markdown") {
        &path[..path.len() - 9]
    } else {
        path
    }
}

pub fn parent_dir(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

pub fn file_name(path: &str) -> &str {
    path.rfind('/').map_or(path, |i| &path[i + 1..])
}

/// `dir` を基準に `rel` を解決する（`.` と `..` を畳む）。ルートより上に出たら None。
fn join_normalized(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if rel.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// `from_dir` から `to` への相対パス。
fn relative_path(from_dir: &str, to: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to_parts: Vec<&str> = to.split('/').collect();
    let common = from
        .iter()
        .zip(&to_parts[..to_parts.len() - 1])
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = vec![".."; from.len() - common];
    out.extend(&to_parts[common..]);
    out.join("/")
}

/// Windowsの `canonicalize` が付ける `\\?\` 接頭辞を、通常のドライブパスなら外す
/// （表示が読みにくく、`file://` URIや他ツールへの受け渡しでも扱いづらいため）。
fn simplify_path(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            if rest.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

fn mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn read_note(root: &Path, rel: &str) -> Option<Note> {
    let abs = root.join(rel);
    let bytes = fs::read(&abs).ok()?;
    let decoded = encoding::decode(bytes);
    let mut note = make_note(rel, decoded.text, mtime_secs(&abs));
    note.encoding = decoded.encoding;
    Some(note)
}

/// UTF-8 でないノートを書き換えない理由
fn not_utf8(encoding: &str) -> String {
    format!("UTF-8 ではないため書き換えません（{encoding} と推定）。先に UTF-8 へ変換してください")
}

fn make_note(rel: &str, text: String, mtime: u64) -> Note {
    let parsed = parse::parse(&text);
    Note {
        path: rel.to_string(),
        name: strip_note_ext(file_name(rel)).to_string(),
        text,
        parsed,
        mtime,
        encoding: None,
    }
}

/// 同じディレクトリに一時ファイルを書いてからrenameする（書き込み途中のクラッシュで壊れない）。
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent directory")?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.rob-tmp"));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(())
}

impl Vault {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        let root = root
            .canonicalize()
            .map(simplify_path)
            .with_context(|| format!("vault not found: {}", root.display()))?;
        if !root.is_dir() {
            bail!("vault is not a directory: {}", root.display());
        }
        let mut v = Vault {
            root,
            ..Default::default()
        };
        v.rescan();
        Ok(v)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn abs(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// 絶対パスをvault相対パスに変換する（vault外や隠しフォルダ内は None）。
    pub fn rel(&self, abs: &Path) -> Option<String> {
        let rel = abs.strip_prefix(&self.root).ok()?;
        let mut parts = Vec::new();
        for c in rel.components() {
            let Component::Normal(s) = c else { return None };
            let s = s.to_str()?;
            if s.starts_with('.') {
                return None;
            }
            parts.push(s);
        }
        (!parts.is_empty()).then(|| parts.join("/"))
    }

    /// ディスクを走査して索引を作り直す。
    pub fn rescan(&mut self) {
        let mut note_paths = Vec::new();
        self.files.clear();
        self.dirs.clear();
        let walker = WalkDir::new(&self.root)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'));
        for entry in walker.filter_map(|e| e.ok()) {
            if entry.depth() == 0 {
                continue;
            }
            let Some(rel) = self.rel(entry.path()) else {
                continue;
            };
            if entry.file_type().is_dir() {
                self.dirs.insert(rel);
            } else if is_note_path(&rel) {
                note_paths.push(rel);
            } else {
                self.files.insert(rel);
            }
        }
        let root = &self.root;
        self.notes = note_paths
            .par_iter()
            .filter_map(|rel| read_note(root, rel).map(|n| (rel.clone(), n)))
            .collect();
        self.rebuild_links();
    }

    /// 1ファイルだけ読み直す（外部エディタでの変更検知用）。索引が変わったら true。
    pub fn reload(&mut self, rel: &str) -> bool {
        if !is_note_path(rel) {
            return false;
        }
        let old = self
            .notes
            .get(rel)
            .map(|n| (n.parsed.aliases.clone(), self.old_targets(rel)));
        let changed = match read_note(&self.root, rel) {
            Some(note) => {
                let same = self
                    .notes
                    .get(rel)
                    .is_some_and(|old| old.text == note.text && old.encoding == note.encoding);
                self.notes.insert(rel.to_string(), note);
                !same
            }
            None => self.notes.remove(rel).is_some(),
        };
        if changed {
            self.reindex_note(rel, old);
        }
        changed
    }

    /// 名前の索引（パス・ファイル名・別名）と、リンクの索引を作り直す。
    fn rebuild_links(&mut self) {
        self.rebuild_names();
        let notes: Vec<&Note> = self.notes.values().collect();
        // リンク解決はノートごとに独立なので並列に行い、最後にパス順で集約する
        #[allow(clippy::type_complexity)]
        let per_note: Vec<(&str, Vec<(&str, Backlink)>, Vec<&str>, bool)> = notes
            .par_iter()
            .filter(|note| !note.parsed.links.is_empty())
            .map(|note| {
                let (found, missing, any) = self.note_links(note);
                (note.path.as_str(), found, missing, any)
            })
            .collect();
        let mut backlinks: HashMap<String, Vec<Backlink>> = HashMap::new();
        let mut unresolved: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut linking = HashSet::new();
        for (source, found, missing, any) in per_note {
            for (dst, b) in found {
                match backlinks.get_mut(dst) {
                    Some(list) => list.push(b),
                    None => {
                        backlinks.insert(dst.to_string(), vec![b]);
                    }
                }
            }
            for target in &missing {
                unresolved
                    .entry(target.to_string())
                    .or_default()
                    .push(source.to_string());
            }
            if any {
                linking.insert(source.to_string());
            }
        }
        self.backlinks = backlinks;
        self.unresolved = unresolved;
        self.linking = linking;
    }

    fn rebuild_names(&mut self) {
        self.lower_paths.clear();
        self.by_name.clear();
        self.by_alias.clear();
        self.file_names.clear();
        for note in self.notes.values() {
            self.lower_paths
                .insert(strip_note_ext(&note.path).to_lowercase(), note.path.clone());
            self.by_name
                .entry(note.name.to_lowercase())
                .or_default()
                .push(note.path.clone());
            for alias in &note.parsed.aliases {
                self.by_alias
                    .entry(alias.to_lowercase())
                    .or_default()
                    .push(note.path.clone());
            }
        }
        for f in &self.files {
            self.file_names
                .entry(file_name(f).to_lowercase())
                .or_default()
                .push(f.clone());
        }
    }

    /// ノートのリンクを解決する: (解決できたリンク先とバックリンク, 解決できなかったリンク先,
    /// 解決できるリンクを1本でも持つか（自己リンクも含む。孤立ノートの判定用）)。
    #[allow(clippy::type_complexity)]
    fn note_links<'a>(&'a self, note: &'a Note) -> (Vec<(&'a str, Backlink)>, Vec<&'a str>, bool) {
        let source: std::sync::Arc<str> = note.path.as_str().into();
        let mut found: Vec<(&str, Backlink)> = Vec::new();
        let mut missing: Vec<&str> = Vec::new();
        let mut any = false;
        for link in &note.parsed.links {
            if let Some(dst) = self.resolve(&link.target, &note.path) {
                any = true;
                // 自己リンクと、同じ行からの重複リンクは数えない
                if dst == note.path || found.iter().any(|(d, b)| *d == dst && b.line == link.line) {
                    continue;
                }
                found.push((
                    dst,
                    Backlink {
                        source: source.clone(),
                        line: link.line,
                    },
                ));
            } else if self.resolve_file(&link.target, &note.path).is_none()
                && !missing.contains(&link.target.as_str())
            {
                missing.push(&link.target);
            }
        }
        (found, missing, any)
    }

    /// 1つのノートのリンクだけを索引に反映し直す（名前の索引は変わっていない前提）。
    /// `old` は差し替える前のノートのリンク先（解決できたもの, できなかったもの）。
    fn relink(&mut self, rel: &str, old: (Vec<String>, Vec<String>)) {
        let (dsts, missing) = old;
        for d in dsts {
            if let Some(list) = self.backlinks.get_mut(&d) {
                list.retain(|b| &*b.source != rel);
                if list.is_empty() {
                    self.backlinks.remove(&d);
                }
            }
        }
        for m in missing {
            if let Some(list) = self.unresolved.get_mut(&m) {
                list.retain(|s| s != rel);
                if list.is_empty() {
                    self.unresolved.remove(&m);
                }
            }
        }
        self.linking.remove(rel);
        let Some(note) = self.notes.get(rel) else {
            return;
        };
        if note.parsed.links.is_empty() {
            return;
        }
        let (found, missing, any) = self.note_links(note);
        let found: Vec<(String, Backlink)> =
            found.into_iter().map(|(d, b)| (d.to_string(), b)).collect();
        let missing: Vec<String> = missing.into_iter().map(str::to_string).collect();
        // 全体を作り直したときと同じ順（リンク元のパス順、同じリンク元の中はリンクの順）に入れる
        for (dst, b) in found {
            let list = self.backlinks.entry(dst).or_default();
            let at = list.partition_point(|x| &*x.source <= rel);
            list.insert(at, b);
        }
        for m in missing {
            let list = self.unresolved.entry(m).or_default();
            let at = list.partition_point(|s| s.as_str() < rel);
            list.insert(at, rel.to_string());
        }
        if any {
            self.linking.insert(rel.to_string());
        }
    }

    /// 差し替える前のノートのリンク先（[`Vault::relink`] で古い分を消すのに使う）。
    fn old_targets(&self, rel: &str) -> (Vec<String>, Vec<String>) {
        let Some(note) = self.notes.get(rel) else {
            return Default::default();
        };
        let (found, missing, _) = self.note_links(note);
        let mut dsts: Vec<String> = found.into_iter().map(|(d, _)| d.to_string()).collect();
        dsts.sort();
        dsts.dedup();
        (dsts, missing.into_iter().map(str::to_string).collect())
    }

    /// ノートを差し替えたあとの索引の更新。名前や別名が変わらなければ、そのノートの分だけ直す。
    /// `old` は差し替える前に [`Vault::old_targets`] で求めたもの。
    fn reindex_note(&mut self, rel: &str, old: Option<OldNote>) {
        let same_names = match (&old, self.notes.get(rel)) {
            (Some((aliases, _)), Some(note)) => *aliases == note.parsed.aliases,
            _ => false,
        };
        if let (true, Some((_, targets))) = (same_names, old) {
            self.relink(rel, targets);
        } else {
            // ノートの追加・削除や別名の変更は、他のノートのリンクの解決結果も変える
            self.rebuild_links();
        }
    }

    // ---- 参照系 ----

    pub fn notes(&self) -> impl Iterator<Item = &Note> {
        self.notes.values()
    }

    pub fn note_count(&self) -> usize {
        self.notes.len()
    }

    pub fn note(&self, rel: &str) -> Option<&Note> {
        self.notes.get(rel)
    }

    /// ノート以外のファイル（画像など）
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(String::as_str)
    }

    pub fn dirs(&self) -> impl Iterator<Item = &str> {
        self.dirs.iter().map(String::as_str)
    }

    fn pick<'a>(candidates: &'a [String], from: &str) -> Option<&'a str> {
        let from_dir = parent_dir(from);
        candidates
            .iter()
            .min_by_key(|p| (parent_dir(p) != from_dir, p.len(), p.as_str()))
            .map(String::as_str)
    }

    /// リンク先文字列をノートのパスに解決する（Obsidianと同じ「最短一致」方式）。
    ///
    /// 1. リンク元からの相対パス 2. vaultルートからのパス 3. パス末尾一致
    /// 4. ファイル名一致（同じフォルダ優先）5. frontmatterのaliases
    pub fn resolve(&self, target: &str, from: &str) -> Option<&str> {
        let t = target.trim();
        let owned;
        let t = if t.contains('\\') {
            owned = t.replace('\\', "/");
            owned.as_str()
        } else {
            t
        };
        let t = strip_note_ext(t);
        if t.is_empty() {
            return None;
        }
        let lower = t.to_lowercase();
        if !lower.contains('/') && !lower.starts_with('.') {
            // 名前だけのリンク（ほとんどがこれ）。同じフォルダを優先する pick は、相対パス・ルートからの
            // 解決と同じ結果になるので、それらを飛ばして名前の索引だけで引く
            if let Some(list) = self.by_name.get(&lower) {
                return Self::pick(list, from);
            }
            return self
                .by_alias
                .get(&lower)
                .and_then(|list| Self::pick(list, from));
        }
        if let Some(joined) = join_normalized(parent_dir(from), &lower) {
            if let Some(p) = self.lower_paths.get(&joined.to_lowercase()) {
                return Some(p);
            }
        }
        let from_root = lower.trim_start_matches("./").trim_start_matches('/');
        if let Some(p) = self.lower_paths.get(from_root) {
            return Some(p);
        }
        if from_root.contains('/') {
            // パスの末尾一致。ファイル名の索引で候補を絞ってから比べる（全ノートを走査しない）
            let suffix = format!("/{from_root}");
            let matches: Vec<String> = self
                .by_name
                .get(file_name(from_root))
                .into_iter()
                .flatten()
                .filter(|p| strip_note_ext(p).to_lowercase().ends_with(&suffix))
                .cloned()
                .collect();
            if let Some(best) = Self::pick(&matches, from) {
                return self.notes.get(best).map(|n| n.path.as_str());
            }
            return None;
        }
        if let Some(list) = self.by_name.get(from_root) {
            return Self::pick(list, from);
        }
        self.by_alias
            .get(from_root)
            .and_then(|list| Self::pick(list, from))
    }

    /// 埋め込み画像など、ノート以外のファイルへのリンクを解決する。
    pub fn resolve_file(&self, target: &str, from: &str) -> Option<&str> {
        let t = target.trim().replace('\\', "/");
        if let Some(joined) = join_normalized(parent_dir(from), &t) {
            if let Some(p) = self.files.get(&joined) {
                return Some(p);
            }
        }
        if let Some(p) = self.files.get(t.trim_start_matches('/')) {
            return Some(p);
        }
        self.file_names
            .get(&file_name(&t).to_lowercase())
            .and_then(|list| Self::pick(list, from))
    }

    pub fn backlinks(&self, rel: &str) -> &[Backlink] {
        self.backlinks.get(rel).map_or(&[], Vec::as_slice)
    }

    /// ノートの指定行（前後の空白を除く）。バックリンクの文脈表示用。
    pub fn line(&self, rel: &str, line: usize) -> &str {
        self.notes
            .get(rel)
            .and_then(|n| n.text.lines().nth(line))
            .map_or("", str::trim)
    }

    /// ノートから出ているリンクと、その解決先。
    pub fn outgoing(&self, rel: &str) -> Vec<(&Link, Option<&str>)> {
        let Some(note) = self.notes.get(rel) else {
            return Vec::new();
        };
        note.parsed
            .links
            .iter()
            .map(|l| (l, self.resolve(&l.target, rel)))
            .collect()
    }

    /// リンク先が存在しないリンク（リンク先文字列 → リンク元ノート）
    pub fn unresolved(&self) -> &BTreeMap<String, Vec<String>> {
        &self.unresolved
    }

    /// このノートの名前（またはaliases）が、リンクにならずに本文中に書かれている箇所。
    /// コードブロック・インラインコード・frontmatter・既存のリンクの中は数えない。
    /// 短すぎる名前（英数字は3文字未満、それ以外は2文字未満）は誤検出が多いので対象外。
    pub fn unlinked_mentions(&self, rel: &str) -> Vec<Mention> {
        const MAX: usize = 300;
        let Some(target) = self.notes.get(rel) else {
            return Vec::new();
        };
        let long_enough = |t: &str| {
            let n = t.chars().count();
            if t.is_ascii() {
                n >= 3
            } else {
                n >= 2
            }
        };
        let mut terms: Vec<String> = std::iter::once(target.name.clone())
            .chain(target.parsed.aliases.iter().cloned())
            .filter(|t| long_enough(t.trim()))
            .map(|t| t.trim().to_string())
            .collect();
        // 長い語を先に試し、「Rust」と「Rust Notes」の両方に当たる場合は長い方を採る
        terms.sort_by_key(|t| std::cmp::Reverse(t.len()));
        terms.dedup();
        if terms.is_empty() {
            return Vec::new();
        }
        let pattern = terms
            .iter()
            .map(|t| regex::escape(t))
            .collect::<Vec<_>>()
            .join("|");
        let Ok(re) = regex::RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .build()
        else {
            return Vec::new();
        };
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');

        let notes: Vec<&Note> = self.notes.values().filter(|n| n.path != rel).collect();
        let mut out: Vec<Mention> = notes
            .par_iter()
            .flat_map_iter(|note| {
                let text = &note.text;
                let links: Vec<std::ops::Range<usize>> = note
                    .parsed
                    .links
                    .iter()
                    .map(|l| mention_guard(text, l))
                    .collect();
                let mut found = Vec::new();
                let mut offset = 0;
                let mut fence = false;
                for (line_no, raw) in text.split_inclusive('\n').enumerate() {
                    let start = offset;
                    offset += raw.len();
                    if start < note.parsed.body_start {
                        continue;
                    }
                    let t = raw.trim_start();
                    if t.starts_with("```") || t.starts_with("~~~") {
                        fence = !fence;
                        continue;
                    }
                    if fence {
                        continue;
                    }
                    let line = raw.trim_end_matches(['\n', '\r']);
                    let code = inline_code_ranges(line);
                    for m in re.find_iter(line) {
                        let (a, b) = (start + m.start(), start + m.end());
                        let inside = |r: &std::ops::Range<usize>| r.start < b && a < r.end;
                        if links.iter().any(inside)
                            || code.iter().any(|r| r.start < m.end() && m.start() < r.end)
                        {
                            continue;
                        }
                        // 英数字の語は、単語の途中に当たったものを除く
                        let ascii = m.as_str().is_ascii();
                        if ascii
                            && (word(line[..m.start()].chars().next_back())
                                || word(line[m.end()..].chars().next()))
                        {
                            continue;
                        }
                        found.push(Mention {
                            source: note.path.clone(),
                            line: line_no,
                            range: a..b,
                            text: m.as_str().to_string(),
                            context: line.trim().to_string(),
                            column: m.start() - (line.len() - line.trim_start().len()),
                        });
                    }
                }
                found
            })
            .collect();
        out.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then(a.range.start.cmp(&b.range.start))
        });
        out.truncate(MAX);
        out
    }

    /// 未リンクの言及を `[[リンク]]` に書き換えた本文を返す（書き込みはしない）。
    /// 本文がその後変わっていて、範囲の文字列が一致しなければ None。
    pub fn link_mention_text(&self, text: &str, mention: &Mention, target: &str) -> Option<String> {
        if text.get(mention.range.clone()) != Some(mention.text.as_str()) {
            return None;
        }
        let note = self.notes.get(target)?;
        let name = if self.resolve(&note.name, &mention.source) == Some(target) {
            note.name.clone()
        } else {
            strip_note_ext(target).to_string()
        };
        let link = if mention.text == name {
            format!("[[{name}]]")
        } else {
            format!("[[{name}|{}]]", mention.text)
        };
        let mut out = text.to_string();
        out.replace_range(mention.range.clone(), &link);
        Some(out)
    }

    /// どこからもリンクされておらず、どこにもリンクしていないノート
    pub fn orphans(&self) -> Vec<&str> {
        self.notes
            .values()
            .filter(|n| self.backlinks(&n.path).is_empty() && !self.linking.contains(&n.path))
            .map(|n| n.path.as_str())
            .collect()
    }

    /// タグ → そのタグを持つノート
    pub fn tags(&self) -> BTreeMap<&str, Vec<&str>> {
        let mut map: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for n in self.notes.values() {
            for t in &n.parsed.tags {
                map.entry(t.as_str()).or_default().push(&n.path);
            }
        }
        map
    }

    /// 解決済みリンクの辺（重複なし）
    pub fn edges(&self) -> Vec<(&str, &str)> {
        let mut set = BTreeSet::new();
        for n in self.notes.values() {
            for l in &n.parsed.links {
                if let Some(dst) = self.resolve(&l.target, &n.path) {
                    if dst != n.path {
                        set.insert((n.path.as_str(), dst));
                    }
                }
            }
        }
        set.into_iter().collect()
    }

    // ---- 更新系 ----

    /// vault外に出るパスや隠しファイルを拒否する。
    fn checked(&self, rel: &str) -> Result<PathBuf> {
        if rel.is_empty() {
            bail!("empty path");
        }
        for seg in rel.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." || seg.contains(['\\', ':']) {
                bail!("invalid path: {rel}");
            }
            if seg.starts_with('.') {
                bail!("hidden paths are not managed by the vault: {rel}");
            }
        }
        Ok(self.root.join(rel))
    }

    /// ディスク上のノートの現在の内容（索引ではなく実ファイルを読む）。無ければ None。
    pub fn disk_text(&self, rel: &str) -> Option<String> {
        let bytes = fs::read(self.checked(rel).ok()?).ok()?;
        Some(encoding::decode(bytes).text)
    }

    /// ノートのファイルを書き換える（アトミック書き込み）。上書きされる内容はローカル履歴に残す。
    /// 索引は変えない。ノートを上書きする処理は、必ずここを通すこと:
    /// 今のファイルが UTF-8 でなければ、文字を壊さないように断る。
    /// `expected` を渡すと、今のファイルがその内容のときだけ書く
    fn overwrite(&self, rel: &str, text: &str, expected: Option<&str>) -> Result<()> {
        let abs = self.checked(rel)?;
        match fs::read(&abs) {
            Ok(bytes) => {
                let old = encoding::decode(bytes);
                if let Some(encoding) = old.encoding {
                    bail!(not_utf8(encoding));
                }
                if expected.is_some_and(|e| e != old.text) {
                    bail!("外部で変更されていたため書き換えませんでした");
                }
                if old.text != text {
                    // 履歴が残せなくても保存自体は止めない
                    let _ = history::snapshot_with(&self.root, rel, &old.text, self.history_limits);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if expected.is_some() {
                    bail!("外部で消されていたため書き換えませんでした");
                }
            }
            // 中身を確かめられないものは上書きしない
            Err(e) => return Err(e).with_context(|| format!("failed to read {rel}")),
        }
        atomic_write(&abs, text.as_bytes()).with_context(|| format!("failed to save {rel}"))
    }

    /// ノートを保存する（アトミック書き込み）。上書きされる内容はローカル履歴に残す。
    /// UTF-8 でないノートは、書き換えずにエラーを返す。
    pub fn write_note(&mut self, rel: &str, text: &str) -> Result<()> {
        self.write_expecting(rel, text, None)
    }

    /// 今のファイルの内容が `expected` のときだけ保存する
    pub fn write_note_if(&mut self, rel: &str, text: &str, expected: &str) -> Result<()> {
        self.write_expecting(rel, text, Some(expected))
    }

    fn write_expecting(&mut self, rel: &str, text: &str, expected: Option<&str>) -> Result<()> {
        let abs = self.checked(rel)?;
        // 今の内容を確かめて書くときは、フォルダもあるはず
        if let (Some(parent), None) = (abs.parent(), expected) {
            fs::create_dir_all(parent)?;
        }
        self.overwrite(rel, text, expected)?;
        self.register_dirs(rel);
        let old = self
            .notes
            .get(rel)
            .map(|n| (n.parsed.aliases.clone(), self.old_targets(rel)));
        self.notes.insert(
            rel.to_string(),
            make_note(rel, text.to_string(), mtime_secs(&abs)),
        );
        self.reindex_note(rel, old);
        Ok(())
    }

    /// UTF-8 でないノートを、UTF-8 に変換する。`encoding` を省くと推定した文字コードで読む。
    /// 元のファイルは、書き換える前に [`history::keep_original`] で残す（残せなければ変換しない）。
    pub fn to_utf8(&mut self, rel: &str, encoding: Option<&str>) -> Result<Converted> {
        if !is_note_path(rel) {
            bail!("ノートではありません: {rel}");
        }
        let abs = self.checked(rel)?;
        let bytes = fs::read(&abs).with_context(|| format!("failed to read {rel}"))?;
        let Some(guessed) = encoding::decode(bytes.clone()).encoding else {
            bail!("すでに UTF-8 です: {rel}");
        };
        let encoding = encoding.unwrap_or(guessed).to_string();
        let Some((text, lossy)) = encoding::decode_as(&bytes, &encoding) else {
            bail!("知らない文字コードです: {encoding}");
        };
        let backup = history::keep_original(&self.root, rel, &bytes)
            .context("元のファイルの写しを残せないため、変換しませんでした")?;
        atomic_write(&abs, text.as_bytes()).with_context(|| format!("failed to save {rel}"))?;
        self.reload(rel);
        Ok(Converted {
            backup,
            encoding,
            lossy,
        })
    }

    fn register_dirs(&mut self, rel: &str) {
        let mut dir = parent_dir(rel);
        while !dir.is_empty() && self.dirs.insert(dir.to_string()) {
            dir = parent_dir(dir);
        }
    }

    /// 名前またはパスから新規ノートを作る。`.md` は自動で補う。作成したパスを返す。
    pub fn create_note(&mut self, name: &str, content: &str) -> Result<String> {
        let mut rel = name.trim().replace('\\', "/").trim_matches('/').to_string();
        if !is_note_path(&rel) {
            rel.push_str(".md");
        }
        let abs = self.checked(&rel)?;
        if abs.exists() {
            bail!("already exists: {rel}");
        }
        self.write_note(&rel, content)?;
        Ok(rel)
    }

    pub fn create_dir(&mut self, rel: &str) -> Result<()> {
        let rel = rel.trim().replace('\\', "/");
        let rel = rel.trim_matches('/');
        let abs = self.checked(rel)?;
        fs::create_dir_all(abs)?;
        self.register_dirs(&format!("{rel}/_"));
        Ok(())
    }

    /// ノート・添付ファイル・フォルダを移動/改名し、vault内のリンクを追従させる。
    /// 書き換えたノートのパス（移動後）を返す。
    pub fn rename(&mut self, old: &str, new: &str) -> Result<Rewritten> {
        self.rename_all(&[(old.to_string(), new.to_string())])
    }

    /// 複数のファイルやフォルダを一度に移す（リンクの書き換えと索引の作り直しは1回で済ませる）。
    /// 1つでも移せないものがあれば、何も動かさずにエラーにする。
    pub fn rename_all(&mut self, moves: &[(String, String)]) -> Result<Rewritten> {
        let mut plan: Vec<Move> = Vec::new();
        for (old, new) in moves {
            let old = old.trim_matches('/').to_string();
            let mut new = new.trim().replace('\\', "/").trim_matches('/').to_string();
            let from = self.checked(&old)?;
            if !from.exists() {
                bail!("not found: {old}");
            }
            let is_dir = from.is_dir();
            if !is_dir && is_note_path(&old) && !is_note_path(&new) {
                new.push_str(".md");
            }
            let to = self.checked(&new)?;
            if old == new {
                continue;
            }
            if to.exists() && old.to_lowercase() != new.to_lowercase() {
                bail!("already exists: {new}");
            }
            if is_dir && new.starts_with(&format!("{old}/")) {
                bail!("cannot move a folder into itself");
            }
            let same = |m: &Move| m.new.to_lowercase() == new.to_lowercase();
            if plan.iter().any(same) {
                bail!("already exists: {new}");
            }
            plan.push(Move {
                old,
                new,
                from,
                to,
                is_dir,
            });
        }
        // 一緒に移すフォルダの中のものは、フォルダごと動く
        let dirs: Vec<String> = plan
            .iter()
            .filter(|m| m.is_dir)
            .map(|m| format!("{}/", m.old))
            .collect();
        plan.retain(|m| !dirs.iter().any(|d| m.old.starts_with(d)));
        if plan.is_empty() {
            return Ok(Rewritten::default());
        }

        // 旧パス → 新パス
        let moved = |p: &str| plan.iter().find_map(|m| m.apply(p));

        let mut rewrites = self.retarget(&moved);
        // 索引を作った後に外部で変わっていたノートは、読み直してから書き換えを作り直す
        let stale: Vec<String> = rewrites
            .iter()
            .map(|(orig, ..)| orig)
            .filter(|p| self.disk_text(p).as_deref() != self.note(p).map(|n| n.text.as_str()))
            .cloned()
            .collect();
        if !stale.is_empty() {
            for path in &stale {
                self.reload(path);
            }
            rewrites = self.retarget(&moved);
        }

        for (i, m) in plan.iter().enumerate() {
            let step = || -> std::io::Result<()> {
                if let Some(parent) = m.to.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(&m.from, &m.to)
            };
            if let Err(e) = step() {
                // 途中まで移したものを戻す
                for done in plan[..i].iter().rev() {
                    let _ = fs::rename(&done.to, &done.from);
                }
                let (old, new) = (&m.old, &m.new);
                return Err(e).with_context(|| format!("failed to rename {old} -> {new}"));
            }
        }
        for m in &plan {
            history::rename(&self.root, &m.old, &m.new);
        }

        // もう移動は済んでいるので、書けないノートがあっても残りは続ける
        let mut out = Rewritten::default();
        for (orig, path, text) in rewrites {
            let before = self.note(&orig).map(|n| n.text.as_str());
            match self.overwrite(&path, &text, before) {
                Ok(()) => out.updated.push(path),
                Err(e) => out.skipped.push((path, format!("{e:#}"))),
            }
        }
        self.rescan();
        Ok(out)
    }

    /// ファイルを、同じフォルダに別の名前で写す。写した先のパスを返す
    pub fn duplicate(&mut self, rel: &str) -> Result<String> {
        let from = self.checked(rel)?;
        if !from.is_file() {
            bail!("not a file: {rel}");
        }
        self.import(&from, parent_dir(rel))
    }

    /// vault の外のファイルを、フォルダ `dir` に写す（同名があれば番号を付ける）。写した先のパスを返す
    pub fn import(&mut self, src: &Path, dir: &str) -> Result<String> {
        let name = src.file_name().context("no file name")?.to_string_lossy();
        // `.` で始まるものは索引に載らないので、写しても見えなくなる
        if !src.is_file() || name.starts_with('.') {
            bail!("not a file: {}", src.display());
        }
        let rel = self.free_path(dir, &name);
        let to = self.checked(&rel)?;
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        // 大きなファイルもあるので、中身は読まずに写す。途中で失敗したものは残さない
        if let Err(e) = fs::copy(src, &to) {
            let _ = fs::remove_file(&to);
            return Err(e).with_context(|| format!("failed to copy {}", src.display()));
        }
        self.register_dirs(&rel);
        if !self.reload(&rel) {
            self.files.insert(rel.clone());
            self.rebuild_links();
        }
        Ok(rel)
    }

    /// フォルダ `dir` の中で、まだ使われていないパス（同名があれば番号を付ける）
    fn free_path(&self, dir: &str, name: &str) -> String {
        let join = |file: &str| {
            if dir.is_empty() {
                file.to_string()
            } else {
                format!("{dir}/{file}")
            }
        };
        let (stem, ext) = match name.rsplit_once('.') {
            Some((stem, ext)) => (stem, format!(".{ext}")),
            None => (name, String::new()),
        };
        let mut candidate = join(name);
        let mut n = 1;
        while self.abs(&candidate).exists() {
            candidate = join(&format!("{stem} {n}{ext}"));
            n += 1;
        }
        candidate
    }

    /// ノートやファイルの移動（`moved`: 旧パス → 新パス）に合わせて、リンクを書き換えた本文を作る。
    /// 書き換えが要るノートごとに (元のパス, 移動後のパス, 書き換えた本文)。書き込みはしない。
    fn retarget(&self, moved: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String, String)> {
        // 旧索引でリンクを解決しながら、書き換え後の本文を作る
        let mut rewrites = Vec::new();
        for note in self.notes.values() {
            let src_new = moved(&note.path);
            let src_final = src_new.as_deref().unwrap_or(&note.path);
            let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
            for link in &note.parsed.links {
                let (dst, dst_is_note) = match self.resolve(&link.target, &note.path) {
                    Some(d) => (d, true),
                    None => match self.resolve_file(&link.target, &note.path) {
                        Some(d) => (d, false),
                        None => continue,
                    },
                };
                let dst_new = moved(dst);
                let dst_final = dst_new.as_deref().unwrap_or(dst);
                let replacement = match link.kind {
                    LinkKind::Wiki => {
                        if dst_new.is_none() {
                            continue;
                        }
                        let shown = if dst_is_note {
                            strip_note_ext(dst_final)
                        } else {
                            dst_final
                        };
                        if link.target.contains('/') {
                            shown.to_string()
                        } else {
                            file_name(shown).to_string()
                        }
                    }
                    LinkKind::Markdown => {
                        if dst_new.is_none() && src_new.is_none() {
                            continue;
                        }
                        parse::percent_encode_path(&relative_path(parent_dir(src_final), dst_final))
                    }
                };
                if note.text[link.span.clone()] != replacement {
                    edits.push((link.span.clone(), replacement));
                }
            }
            if edits.is_empty() {
                continue;
            }
            let mut text = note.text.clone();
            for (span, rep) in edits.into_iter().rev() {
                text.replace_range(span, &rep);
            }
            rewrites.push((note.path.clone(), src_final.to_string(), text));
        }

        rewrites
    }

    /// ノート `path` の `line` 行目（0始まり）の見出しを `new` に変え、その見出しへのリンクを追従させる。
    /// 同じ名前の見出しが複数あるとき、リンクが指すのは最初のものだけ。
    pub fn rename_heading(&mut self, path: &str, line: usize, new: &str) -> Result<Rewritten> {
        self.reload(path);
        let note = self
            .note(path)
            .with_context(|| format!("not found: {path}"))?;
        if let Some(encoding) = note.encoding {
            bail!("{path}: {}", not_utf8(encoding));
        }
        let headings = &note.parsed.headings;
        let index = headings
            .iter()
            .position(|h| h.line == line)
            .context("見出しが見つかりません")?;
        // 書いた後に、見出しとして読まれる文字（末尾の `#` は落ちる）
        let new = new.split_whitespace().collect::<Vec<_>>().join(" ");
        let new = parse::parse_heading(&format!("# {new}"), 0)
            .map(|h| h.text)
            .unwrap_or_default();
        let key = block::heading_key(&new);
        if new.is_empty() || (key.is_empty() && block::heading_link(&new).is_empty()) {
            bail!("見出しの名前が空か、記号だけです");
        }
        let clash = headings.iter().enumerate().any(|(i, h)| {
            i != index
                && (h.text.to_lowercase() == new.to_lowercase()
                    || (!key.is_empty() && block::heading_key(&h.text) == key))
        });
        if clash {
            bail!("同じ名前の見出しがすでにあります: {new}");
        }

        // 索引を作った後に外部で変わっていたノートは、読み直してから書き換えを作り直す
        let stale: Vec<String> = self
            .heading_rewrites(path, index, &new)
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| self.disk_text(p).as_deref() != self.note(p).map(|n| n.text.as_str()))
            .collect();
        for path in &stale {
            self.reload(path);
        }
        let mut rewrites = self.heading_rewrites(path, index, &new);
        // 見出しのあるノートに書けなければ、何も変えない
        if let Some(i) = rewrites.iter().position(|(p, _)| p == path) {
            let (_, text) = rewrites.remove(i);
            self.write_note(path, &text)?;
        }
        let mut out = self.write_all(rewrites);
        out.updated.insert(0, path.to_string());
        Ok(out)
    }

    /// `path` の `index` 番目の見出しを `new` に変えるときの、書き換えが要るノートと本文
    fn heading_rewrites(&self, path: &str, index: usize, new: &str) -> Vec<(String, String)> {
        let Some(owner) = self.note(path) else {
            return Vec::new();
        };
        let headings = &owner.parsed.headings;
        let Some(heading) = headings.get(index) else {
            return Vec::new();
        };
        // 見出しの行の中の、文字の範囲
        let line_start: usize = owner
            .text
            .split_inclusive('\n')
            .take(heading.line)
            .map(str::len)
            .sum();
        let line = owner.text[line_start..].lines().next().unwrap_or("");
        let marks = line.find('#').unwrap_or(0) + usize::from(heading.level);
        let gap = line[marks..].len() - line[marks..].trim_start().len();
        let start = line_start + marks + gap;
        let own = start..start + heading.text.len();

        let mut out = Vec::new();
        for note in self.notes.values() {
            let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
            let here = note.path == path;
            if here {
                let space = if gap == 0 { " " } else { "" };
                edits.push((own.clone(), format!("{space}{new}")));
            }
            let local = note.parsed.local_links.iter().filter(|_| here);
            let links = note
                .parsed
                .links
                .iter()
                .filter(|l| l.heading.is_some())
                .filter(|l| self.resolve(&l.target, &note.path) == Some(path));
            for link in links.chain(local) {
                let Some(range) = heading_span(&note.text, link) else {
                    continue;
                };
                // 見出しの中に書かれたリンクは、見出しごと置き換わる
                if here && range.start < own.end && own.start < range.end {
                    continue;
                }
                let raw = &note.text[range.clone()];
                let text = heading_target(raw, link.kind, headings, index, new);
                if text != raw {
                    edits.push((range, text));
                }
            }
            if edits.is_empty() {
                continue;
            }
            edits.sort_by_key(|(r, _)| r.start);
            let mut text = note.text.clone();
            for (range, rep) in edits.into_iter().rev() {
                text.replace_range(range, &rep);
            }
            out.push((note.path.clone(), text));
        }
        out
    }

    /// `source` の本文を `target` の末尾に足し、`source` へのリンクを `target` に付け替える
    /// （ノートコンポーザーの「結合」）。`source` のファイルは消さないので、呼び出し側でゴミ箱へ移す。
    pub fn merge(&mut self, source: &str, target: &str) -> Result<Rewritten> {
        if source == target {
            bail!("同じノートには結合できません");
        }
        let (Some(src), Some(dst)) = (self.notes.get(source), self.notes.get(target)) else {
            bail!("ノートが見つかりません");
        };
        for note in [src, dst] {
            if let Some(encoding) = note.encoding {
                bail!("{}: {}", note.path, not_utf8(encoding));
            }
        }
        let target_text = dst.text.clone();
        let source_text = src.text.clone();
        let (source_path, target_path) = (source.to_string(), target.to_string());
        let moved = move |p: &str| (p == source_path).then(|| target_path.clone());
        let mut source_body = source_text;
        let mut target_body = target_text;
        let mut others = Vec::new();
        for (orig, _, text) in self.retarget(&moved) {
            if orig == source {
                // 結合元の本文（相対パスのリンクは結合先の場所に合わせて書き換え済み）
                source_body = text;
            } else if orig == target {
                target_body = text;
            } else {
                others.push((orig, text));
            }
        }
        // 結合元の frontmatter は、本文の途中に入らないよう外す
        if let Some(fm) = crate::props::block(&source_body) {
            source_body = source_body[fm.end..]
                .trim_start_matches(['\n', '\r'])
                .to_string();
        }
        let mut merged = target_body.trim_end().to_string();
        if !merged.is_empty() {
            merged.push_str("\n\n");
        }
        merged.push_str(&source_body);
        if !merged.ends_with('\n') {
            merged.push('\n');
        }
        self.write_note(target, &merged)?;
        let mut out = self.write_all(others);
        out.updated.insert(0, target.to_string());
        Ok(out)
    }

    /// 複数のノートを保存する。書けないノートがあっても残りは続ける
    fn write_all(&mut self, notes: Vec<(String, String)>) -> Rewritten {
        let mut out = Rewritten::default();
        for (path, text) in notes {
            match self.write_note(&path, &text) {
                Ok(()) => out.updated.push(path),
                Err(e) => out.skipped.push((path, format!("{e:#}"))),
            }
        }
        out
    }

    /// タグを改名する。本文の `#古い` と `#古い/子`、frontmatterの tags を書き換える。
    pub fn rename_tag(&mut self, old: &str, new: &str) -> Result<Rewritten> {
        let old = old.trim().trim_start_matches('#');
        let new = new.trim().trim_start_matches('#');
        if old.is_empty() || new.is_empty() {
            bail!("tag name is empty");
        }
        if new.contains(|c: char| c.is_whitespace() || c == '#') {
            bail!("invalid tag name: {new}");
        }
        let lower = old.to_lowercase();
        // 大文字小文字は区別しない（Obsidianと同じ）。子タグは残りの部分をそのまま保つ
        let rename = |tag: &str| -> Option<String> {
            let t = tag.to_lowercase();
            if t == lower {
                Some(new.to_string())
            } else if t.starts_with(&format!("{lower}/")) {
                Some(format!("{new}{}", &tag[old.len()..]))
            } else {
                None
            }
        };
        let mut changes: Vec<(String, String)> = Vec::new();
        for note in self.notes.values() {
            let mut text = note.text.clone();
            for span in note.parsed.tag_spans.iter().rev() {
                if let Some(rep) = rename(&note.text[span.clone()]) {
                    text.replace_range(span.clone(), &rep);
                }
            }
            if let Some(props) = crate::props::read(&text) {
                for p in props
                    .iter()
                    .filter(|p| matches!(p.key.as_str(), "tags" | "tag"))
                {
                    let value = match &p.value {
                        crate::props::Value::List(items) => {
                            let renamed: Vec<String> = items
                                .iter()
                                .map(|t| {
                                    rename(t.trim_start_matches('#')).unwrap_or_else(|| t.clone())
                                })
                                .collect();
                            (renamed != *items).then_some(crate::props::Value::List(renamed))
                        }
                        // `tags: a b` や `tags: a, b` のような1行の書き方
                        crate::props::Value::Text(t) => {
                            let parts: Vec<&str> =
                                t.split([' ', ',']).filter(|s| !s.is_empty()).collect();
                            let renamed: Vec<String> = parts
                                .iter()
                                .map(|s| {
                                    rename(s.trim_start_matches('#'))
                                        .unwrap_or_else(|| s.to_string())
                                })
                                .collect();
                            let changed = renamed.iter().zip(&parts).any(|(a, b)| a != b);
                            changed.then(|| crate::props::Value::Text(renamed.join(", ")))
                        }
                        crate::props::Value::Raw(_) => None,
                    };
                    if let Some(v) = value {
                        text = crate::props::set(&text, &p.key, &v);
                    }
                }
            }
            if text != note.text {
                changes.push((note.path.clone(), text));
            }
        }
        Ok(self.write_all(changes))
    }

    /// ディスクの状態に合わせて、変わったノートだけを読み直す（更新日時で判定）。
    /// 添付ファイルやフォルダが増減していれば全体を読み直す。読み直したノートの数を返す。
    pub fn refresh(&mut self) -> usize {
        let mut seen: HashMap<String, u64> = HashMap::new();
        let mut files = BTreeSet::new();
        let walker = WalkDir::new(&self.root)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'));
        for entry in walker.filter_map(|e| e.ok()) {
            if entry.depth() == 0 || entry.file_type().is_dir() {
                continue;
            }
            let Some(rel) = self.rel(entry.path()) else {
                continue;
            };
            if is_note_path(&rel) {
                seen.insert(rel, mtime_secs(entry.path()));
            } else {
                files.insert(rel);
            }
        }
        if files != self.files {
            self.rescan();
            return self.notes.len();
        }
        let mut stale: Vec<String> = seen
            .iter()
            .filter(|(rel, mtime)| self.notes.get(*rel).is_none_or(|n| n.mtime != **mtime))
            .map(|(rel, _)| rel.clone())
            .collect();
        stale.extend(
            self.notes
                .keys()
                .filter(|rel| !seen.contains_key(*rel))
                .cloned(),
        );
        stale.sort();
        let mut count = 0;
        for rel in stale {
            if self.reload(&rel) {
                count += 1;
            }
        }
        count
    }

    // ---- デイリーノート ----

    /// `.obsidian/<file>` の文字列設定を読む（空文字は無いものとして扱う）。
    fn obsidian_setting(&self, file: &str, key: &str) -> Option<String> {
        let text = fs::read_to_string(self.root.join(".obsidian").join(file)).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let s = value.get(key)?.as_str()?.trim().trim_matches('/');
        (!s.is_empty()).then(|| s.to_string())
    }

    /// プロパティの型（`.obsidian/types.json`）。指定の無いプロパティは含まない
    pub fn property_types(&self) -> BTreeMap<String, crate::props::PropType> {
        let Ok(text) = fs::read_to_string(self.root.join(".obsidian").join("types.json")) else {
            return BTreeMap::new();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return BTreeMap::new();
        };
        value
            .get("types")
            .and_then(|t| t.as_object())
            .map(|types| {
                types
                    .iter()
                    .filter_map(|(k, v)| {
                        Some((
                            k.clone(),
                            crate::props::PropType::from_obsidian(v.as_str()?)?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// プロパティの型を `.obsidian/types.json` に書く（ほかの項目はそのまま残す）
    pub fn set_property_type(&self, key: &str, ty: crate::props::PropType) -> Result<()> {
        let dir = self.root.join(".obsidian");
        let path = dir.join("types.json");
        let mut value = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        let types = value
            .as_object_mut()
            .expect("上でオブジェクトに限った")
            .entry("types")
            .or_insert_with(|| serde_json::json!({}));
        if !types.is_object() {
            *types = serde_json::json!({});
        }
        types
            .as_object_mut()
            .expect("上でオブジェクトにした")
            .insert(key.to_string(), ty.obsidian_name().into());
        fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(&value)?;
        atomic_write(&path, json.as_bytes()).context("failed to save .obsidian/types.json")
    }

    /// すべてのノートでプロパティの名前を変える（`skip` が true のノートは除く。開いているノートなど）。
    /// 型の指定（`types.json`）も移す
    pub fn rename_property(
        &mut self,
        old: &str,
        new: &str,
        skip: &dyn Fn(&str) -> bool,
    ) -> Result<Rewritten> {
        crate::props::check_key(new).map_err(|e| anyhow::anyhow!(e))?;
        let targets: Vec<(String, String)> = self
            .notes
            .values()
            .filter(|n| !skip(&n.path))
            .filter(|n| {
                crate::props::read(&n.text).is_some_and(|ps| ps.iter().any(|p| p.key == old))
            })
            .map(|n| (n.path.clone(), n.text.clone()))
            .collect();
        let mut changes = Vec::new();
        let mut failed = Vec::new();
        for (path, text) in targets {
            match crate::props::rename(&text, old, new) {
                Ok(text) => changes.push((path, text)),
                Err(why) => failed.push((path, why)),
            }
        }
        let mut out = self.write_all(changes);
        out.skipped.extend(failed);
        out.updated.sort();
        out.skipped.sort();
        // 型の指定を新しい名前に移す（新しい名前に指定が無いときだけ）
        let types = self.property_types();
        if let (Some(&ty), None) = (types.get(old), types.get(new.trim())) {
            self.set_property_type(new.trim(), ty)?;
        }
        Ok(out)
    }

    /// vault のノートで使われているプロパティの名前（多い順）
    pub fn property_keys(&self) -> Vec<String> {
        let mut count: HashMap<String, usize> = HashMap::new();
        for note in self.notes.values() {
            for p in crate::props::read(&note.text).unwrap_or_default() {
                *count.entry(p.key).or_default() += 1;
            }
        }
        let mut keys: Vec<(String, usize)> = count.into_iter().collect();
        keys.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        keys.into_iter().map(|(k, _)| k).collect()
    }

    /// ノートに貼り付ける添付ファイルの保存先パス（vault相対）。Obsidianの設定
    /// （`.obsidian/app.json` の attachmentFolderPath）に従い、同名があれば番号を付ける。
    /// 設定が無ければvaultのルート。`./` で始まる設定はノートと同じフォルダからの相対。
    pub fn attachment_path(&self, note: &str, name: &str) -> String {
        let setting = self.obsidian_setting("app.json", "attachmentFolderPath");
        let folder = match setting.as_deref() {
            None => String::new(),
            Some(".") => parent_dir(note).to_string(),
            Some(s) if s.starts_with("./") => {
                join_normalized(parent_dir(note), &s[2..]).unwrap_or_default()
            }
            Some(s) => s.to_string(),
        };
        self.free_path(&folder, name)
    }

    /// 添付ファイル（ノート以外）を書き込む。
    pub fn write_file(&mut self, rel: &str, bytes: &[u8]) -> Result<()> {
        let abs = self.checked(rel)?;
        if is_note_path(rel) {
            bail!("use write_note for notes: {rel}");
        }
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write(&abs, bytes).with_context(|| format!("failed to save {rel}"))?;
        self.register_dirs(rel);
        self.files.insert(rel.to_string());
        self.rebuild_links();
        Ok(())
    }

    /// ノートを印刷用の HTML 1つにして `.robsidian/print/` に書き、その場所を返す。前に書いたものは消す。
    /// 一時フォルダに置かないのは、ほかの人から読めることと、開けないブラウザがあるため
    /// （Ubuntu の Firefox は、`/tmp` とホームの直下の隠しフォルダを読めない）
    pub fn write_print(&self, rel: &str) -> Result<PathBuf> {
        let html = crate::export::single(self, rel)?;
        let dir = self.root.join(".robsidian").join("print");
        if dir.is_dir() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        // URL として開くので、特別な意味になる文字を避ける
        let name = strip_note_ext(file_name(rel)).replace([' ', '#', '?', '%'], "-");
        let path = dir.join(format!("{name}.html"));
        atomic_write(&path, html.as_bytes())?;
        Ok(path)
    }

    /// テンプレートを置くフォルダ。Obsidianの設定（`.obsidian/templates.json` の folder）、
    /// 無ければ `templates`。
    pub fn template_folder(&self) -> String {
        self.obsidian_setting("templates.json", "folder")
            .unwrap_or_else(|| "templates".to_string())
    }

    /// テンプレートフォルダ内のノート（パス順）。
    pub fn templates(&self) -> Vec<&str> {
        let prefix = format!("{}/", self.template_folder());
        self.notes
            .keys()
            .filter(|p| p.starts_with(&prefix))
            .map(String::as_str)
            .collect()
    }

    /// 名前（テンプレートフォルダからの相対パス、拡張子なしでも可）またはパスでテンプレートを探す。
    pub fn find_template(&self, name: &str) -> Option<&str> {
        let name = name.trim().trim_end_matches(".md");
        let folder = self.template_folder();
        self.templates().into_iter().find(|p| {
            let stem = p.trim_end_matches(".md");
            stem == name
                || stem
                    .strip_prefix(&folder)
                    .map(|s| s.trim_start_matches('/'))
                    == Some(name)
                || file_name(stem) == name
        })
    }

    /// テンプレートを展開した本文。`title` は作るノートの名前。
    pub fn render_template(&self, template: &str, title: &str) -> Option<String> {
        self.render_template_at(template, title, &chrono::Local::now())
    }

    fn render_template_at(
        &self,
        template: &str,
        title: &str,
        time: &chrono::DateTime<chrono::Local>,
    ) -> Option<String> {
        let text = &self.notes.get(template)?.text;
        Some(template::render(text, title, time))
    }

    /// 指定日のデイリーノートのパス。Obsidianの設定
    /// （`.obsidian/daily-notes.json` の folder / format）があればそれに従う。
    pub fn daily_path(&self, date: chrono::NaiveDate) -> String {
        self.daily_paths()(date)
    }

    /// 日付からデイリーノートのパスを作る関数（設定を読むのは1回だけ。何日ぶんも調べるときに使う）
    pub fn daily_paths(&self) -> impl Fn(chrono::NaiveDate) -> String {
        let format = self
            .obsidian_setting("daily-notes.json", "format")
            .unwrap_or_else(|| "YYYY-MM-DD".to_string());
        let folder = self.obsidian_setting("daily-notes.json", "folder");
        move |date| {
            let name = template::format_moment(&date.and_time(chrono::NaiveTime::MIN), &format);
            match &folder {
                Some(folder) => format!("{folder}/{name}.md"),
                None => format!("{name}.md"),
            }
        }
    }

    /// 今日のデイリーノートを（無ければ作って）返す。作るときは、Obsidianの設定で
    /// 指定されたテンプレート（`.obsidian/daily-notes.json` の template）を展開する。
    pub fn daily(&mut self) -> Result<String> {
        self.daily_on(chrono::Local::now().date_naive())
    }

    /// 指定日のデイリーノートを（無ければ作って）返す。テンプレートの日付は、その日になる
    pub fn daily_on(&mut self, date: chrono::NaiveDate) -> Result<String> {
        let rel = self.daily_path(date);
        if !self.notes.contains_key(&rel) {
            if self.abs(&rel).exists() {
                self.reload(&rel);
            } else {
                let title = strip_note_ext(file_name(&rel)).to_string();
                let now = chrono::Local::now();
                // 夏時間でその時刻が無い日は、今の日時で代える
                let time = date
                    .and_time(now.time())
                    .and_local_timezone(chrono::Local)
                    .earliest()
                    .unwrap_or(now);
                let body = self
                    .obsidian_setting("daily-notes.json", "template")
                    .and_then(|t| {
                        // テンプレートのフォルダの外にあるノートも指定できる（Obsidian と同じ）
                        let path = format!("{}.md", strip_note_ext(&t));
                        let found = self.note(&path).map(|n| n.path.as_str());
                        found.or_else(|| self.find_template(&t)).map(str::to_string)
                    })
                    .and_then(|t| self.render_template_at(&t, &title, &time))
                    .unwrap_or_default();
                self.write_note(&rel, &body)?;
            }
        }
        Ok(rel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 「日本語 #tag [[a]]」（Shift_JIS）。`[x](a.md)` とプロパティも持つ
    fn sjis() -> Vec<u8> {
        let mut b = b"---\nstat: x\n---\n".to_vec();
        b.extend([0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea]);
        b.extend(b" #tag [[a]] [x](a.md)\n");
        b
    }

    fn vault_with_sjis() -> (tempfile::TempDir, Vault) {
        let (d, _) = vault(&[("a.md", "A\n"), ("b.md", "[[a]] #tag\n")]);
        fs::write(d.path().join("s.md"), sjis()).unwrap();
        let v = Vault::open(d.path()).unwrap();
        (d, v)
    }

    #[test]
    fn never_rewrites_notes_that_are_not_utf8() {
        let (d, mut v) = vault_with_sjis();
        let same = |rel: &str| assert_eq!(fs::read(d.path().join(rel)).unwrap(), sjis());
        // 読むのは正しい文字で読め、検索やリンクにも使える
        let note = v.note("s.md").unwrap();
        assert!(note.text.contains("日本語"), "{}", note.text);
        assert_eq!(note.encoding, Some("Shift_JIS"));
        assert_eq!(v.backlinks("a.md").len(), 2);

        // 直接の保存
        assert!(v.write_note("s.md", "x").is_err());
        same("s.md");
        // 改名でのリンクの書き換え: ほかのノートは直し、飛ばしたものを知らせる
        let r = v.rename("a.md", "c").unwrap();
        assert_eq!(r.updated, ["b.md"]);
        assert_eq!(r.skipped.len(), 1);
        assert_eq!(r.skipped[0].0, "s.md");
        same("s.md");
        // タグとプロパティの改名
        let r = v.rename_tag("tag", "label").unwrap();
        assert_eq!((r.updated.len(), r.skipped.len()), (1, 1));
        let r = v.rename_property("stat", "status", &|_| false).unwrap();
        assert_eq!((r.updated.len(), r.skipped.len()), (0, 1));
        // 結合は、元でも先でもしない
        assert!(v.merge("s.md", "b.md").is_err());
        assert!(v.merge("b.md", "s.md").is_err());
        same("s.md");
        // ノート自身の移動は、中身に触れないのでできる
        v.rename("s.md", "sub/s.md").unwrap();
        same("sub/s.md");
    }

    #[test]
    fn converts_to_utf8_and_keeps_the_original() {
        let (d, mut v) = vault_with_sjis();
        assert!(v.to_utf8("a.md", None).is_err());
        assert!(v.to_utf8("s.md", Some("なにか")).is_err());
        let c = v.to_utf8("s.md", None).unwrap();
        assert_eq!((c.encoding.as_str(), c.lossy), ("Shift_JIS", false));
        assert_eq!(fs::read(&c.backup).unwrap(), sjis());
        assert!(d.path().join("s.md").exists());
        let text = fs::read_to_string(d.path().join("s.md")).unwrap();
        assert!(text.contains("日本語 #tag"));
        // 変換した後は、ふつうに書ける。元の写しは、履歴の一覧には出さず、整理でも消さない
        assert_eq!(v.note("s.md").unwrap().encoding, None);
        v.history_limits.versions = 1;
        v.write_note("s.md", "1").unwrap();
        v.write_note("s.md", "2").unwrap();
        assert_eq!(history::list(d.path(), "s.md").len(), 1);
        assert!(c.backup.exists());
    }

    #[test]
    fn rename_keeps_history_and_external_changes() {
        let (d, mut v) = vault(&[("a.md", "A\n"), ("b.md", "old [[a]]\n")]);
        // 索引を作った後に、外部で書き換えられた
        fs::write(d.path().join("b.md"), "new [[a]] more\n").unwrap();
        let r = v.rename("a.md", "c").unwrap();
        assert_eq!(r.updated, ["b.md"]);
        assert_eq!(v.note("b.md").unwrap().text, "new [[c]] more\n");
        // 書き換える前の内容が、履歴に残る
        let versions = history::list(d.path(), "b.md");
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].read().unwrap(), "new [[a]] more\n");
    }

    #[test]
    fn renamed_headings_keep_links() {
        let (d, mut v) = vault(&[
            (
                "n.md",
                "---\nx: 1\n---\n## My Plan ##\n[[#my plan]] [t](#my-plan) [[#^id]]\n### 細目\n## 別 [[#My Plan]]\n## 細目\n",
            ),
            (
                "a.md",
                "[[n#My Plan]] ![[n#my plan#細目|x]] [m](n.md#My%20Plan) [s](n.md#my-plan \"t\") [p](<n.md#My Plan>)\n| [[n#My Plan\\|別名]] |\n[[n]] [[n#別 My Plan]] [[b#My Plan]]\n`[[n#My Plan]]`",
            ),
            ("b.md", "# My Plan\n[[#My Plan]]"),
        ]);
        let done = v.rename_heading("n.md", 3, " 計画: (案) | 1 ").unwrap();
        assert_eq!(done.updated, ["n.md", "a.md"]);
        let text = |v: &Vault, p: &str| v.note(p).unwrap().text.clone();
        assert_eq!(
            text(&v, "n.md"),
            "---\nx: 1\n---\n## 計画: (案) | 1 ##\n[[#計画 (案) 1]] [t](#計画-案-1) [[#^id]]\n### 細目\n## 別 [[#計画 (案) 1]]\n## 細目\n"
        );
        assert_eq!(
            text(&v, "a.md"),
            "[[n#計画 (案) 1]] ![[n#計画 (案) 1#細目|x]] [m](n.md#計画%20%28案%29%201) [s](n.md#計画-案-1 \"t\") [p](<n.md#計画%20%28案%29%201>)\n| [[n#計画 (案) 1\\|別名]] |\n[[n]] [[n#別 My Plan]] [[b#My Plan]]\n`[[n#My Plan]]`"
        );
        assert_eq!(text(&v, "b.md"), "# My Plan\n[[#My Plan]]");
        // 書き換えた後も、同じ見出しに届く
        let n = v.note("n.md").unwrap();
        for link in &v.note("a.md").unwrap().parsed.links[..5] {
            let want = link.heading.as_deref().unwrap();
            let want = want.split('#').next().unwrap();
            assert_eq!(block::find_heading(&n.parsed.headings, want), Some(0));
        }

        // 2つ目の同じ名前の見出しは、リンクの先ではない
        v.rename_heading("n.md", 7, "後ろ").unwrap();
        assert!(text(&v, "a.md").contains("#細目|x"));
        // ほかの見出しと同じ名前、空、見出しでない行は断る
        for (line, name) in [(5, "後ろ"), (5, " # "), (4, "x")] {
            assert!(
                v.rename_heading("n.md", line, name).is_err(),
                "{line} {name}"
            );
        }
        // 書き換える前の内容は、履歴に残る
        assert!(!history::list(d.path(), "a.md").is_empty());
    }

    #[test]
    fn moves_many_at_once_or_nothing() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let (d, mut v) = vault(&[
            ("a.md", "[m](b.md) [[c]] ![[p.png]]"),
            ("b.md", "[m](a.md) [n](dir/x.md)"),
            ("c.md", "[m](a.md)"),
            ("p.png", ""),
            ("dir/x.md", "[m](../b.md)"),
            ("dst/c.md", ""),
        ]);
        // 1つでも移せなければ、何も動かない
        let clash = [pair("a.md", "dst/a.md"), pair("c.md", "dst/c.md")];
        assert!(v.rename_all(&clash).is_err());
        let twice = [pair("a.md", "dst/z.md"), pair("b.md", "dst/Z.md")];
        assert!(v.rename_all(&twice).is_err());
        assert!(v
            .rename_all(&[pair("a.md", "dst/a.md"), pair("ない.md", "x")])
            .is_err());
        assert!(v.note("a.md").is_some() && d.path().join("a.md").exists());
        // 一緒に移すもの同士のリンクも、残るノートのリンクも合う
        let done = v
            .rename_all(&[
                pair("a.md", "dst/a.md"),
                pair("b.md", "dst/b.md"),
                pair("p.png", "dst/p.png"),
                pair("dir", "dst/dir"),
                pair("dir/x.md", "dst/x.md"),
            ])
            .unwrap();
        assert!(done.skipped.is_empty());
        let text = |p: &str| v.note(p).unwrap().text.clone();
        assert_eq!(text("dst/a.md"), "[m](b.md) [[c]] ![[p.png]]");
        assert_eq!(text("dst/b.md"), "[m](a.md) [n](dir/x.md)");
        assert_eq!(text("c.md"), "[m](dst/a.md)");
        // フォルダと、その中のノートを両方選んでいたら、フォルダごと動く
        assert_eq!(text("dst/dir/x.md"), "[m](../b.md)");
        assert!(v.note("dst/x.md").is_none());
    }

    #[test]
    fn copies_get_free_names() {
        let (d, mut v) = vault(&[("n/a.md", "x"), ("n/a 1.md", ""), ("n/LICENSE", "l")]);
        assert_eq!(v.duplicate("n/a.md").unwrap(), "n/a 2.md");
        assert_eq!(v.note("n/a 2.md").unwrap().text, "x");
        assert_eq!(v.duplicate("n/LICENSE").unwrap(), "n/LICENSE 1");
        assert!(v.duplicate("n").is_err());
        // vault の外から
        let out = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let p = out.path().join(name);
            fs::write(&p, "外").unwrap();
            p
        };
        assert_eq!(v.import(&file("p.png"), "新/中").unwrap(), "新/中/p.png");
        assert!(v.files().any(|f| f == "新/中/p.png"));
        assert!(v.dirs().any(|f| f == "新"));
        assert_eq!(v.import(&file("m.md"), "").unwrap(), "m.md");
        assert_eq!(v.note("m.md").unwrap().text, "外");
        assert!(v.import(&file(".hidden"), "").is_err());
        assert!(v.import(out.path(), "").is_err());
        assert!(v.import(&file("q.png"), "../外").is_err());
        assert!(d.path().join("n/a 2.md").exists());
    }

    fn vault(files: &[(&str, &str)]) -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let abs = dir.path().join(path);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, text).unwrap();
        }
        let v = Vault::open(dir.path()).unwrap();
        (dir, v)
    }

    #[test]
    fn scan_and_resolve() {
        let (_d, v) = vault(&[
            ("a.md", "[[B]] [[sub/c]] [[missing]] ![[pic.png]]"),
            ("B.md", "---\naliases: [Bee]\n---\n[[a]]"),
            ("sub/c.md", "[up](../a.md) [[Bee]]"),
            ("sub/b.md", "[[b]]"),
            ("img/pic.png", ""),
            (".obsidian/x.md", "[[a]]"),
        ]);
        assert_eq!(v.note_count(), 4);
        assert_eq!(v.resolve("b", "a.md"), Some("B.md"));
        // 同じフォルダのノートを優先
        assert_eq!(v.resolve("b", "sub/c.md"), Some("sub/b.md"));
        assert_eq!(v.resolve("Bee", "sub/c.md"), Some("B.md"));
        assert_eq!(v.resolve_file("pic.png", "a.md"), Some("img/pic.png"));
        let sources: Vec<&str> = v.backlinks("a.md").iter().map(|b| &*b.source).collect();
        assert_eq!(sources, ["B.md", "sub/c.md"]);
        assert_eq!(v.unresolved().keys().collect::<Vec<_>>(), ["missing"]);
        assert!(v.orphans().is_empty());
    }

    /// 差分更新した索引が、全体を作り直した索引と一致することを確かめる。
    fn assert_index_matches_fresh(v: &Vault) {
        let fresh = Vault::open(v.root()).unwrap();
        let mut keys: Vec<&String> = fresh.backlinks.keys().chain(v.backlinks.keys()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            assert_eq!(v.backlinks(k), fresh.backlinks(k), "backlinks of {k}");
        }
        assert_eq!(v.unresolved, fresh.unresolved);
        assert_eq!(v.orphans(), fresh.orphans());
        assert_eq!(v.linking, fresh.linking);
    }

    #[test]
    fn incremental_index_matches_full_rebuild() {
        let (d, mut v) = vault(&[
            ("a.md", "[[b]] [[c]] [[missing]]"),
            ("b.md", "[[a]]\n[[a]] [[c]]"),
            ("c.md", "nothing"),
            ("sub/d.md", "[[a]] [[sub/e]]"),
            ("sub/e.md", "---\naliases: [Echo]\n---\n[[d]]"),
        ]);
        assert_index_matches_fresh(&v);
        // 既存ノートの書き換え（差分更新）
        v.write_note("c.md", "[[a]] [[b]] [[gone]]").unwrap();
        assert_index_matches_fresh(&v);
        v.write_note("a.md", "no links now").unwrap();
        assert_index_matches_fresh(&v);
        v.write_note("b.md", "[[Echo]] [[c]]\n[[missing]]").unwrap();
        assert_index_matches_fresh(&v);
        // 別名の変更・新しいノート・削除は全体の作り直し
        v.write_note("sub/e.md", "---\naliases: [Other]\n---\n")
            .unwrap();
        assert_index_matches_fresh(&v);
        v.write_note("missing.md", "[[a]]").unwrap();
        assert_index_matches_fresh(&v);
        fs::remove_file(d.path().join("c.md")).unwrap();
        v.reload("c.md");
        assert_index_matches_fresh(&v);
        fs::write(d.path().join("b.md"), "[[a]] [[sub/d]]").unwrap();
        v.reload("b.md");
        assert_index_matches_fresh(&v);
    }

    #[test]
    fn write_create_reload() {
        let (d, mut v) = vault(&[("a.md", "x")]);
        let rel = v.create_note("dir/New Note", "[[a]] #t").unwrap();
        assert_eq!(rel, "dir/New Note.md");
        assert!(v.create_note("dir/New Note", "").is_err());
        assert!(v.create_note("../evil", "").is_err());
        assert_eq!(v.backlinks("a.md").len(), 1);
        assert_eq!(v.tags()["t"], ["dir/New Note.md"]);
        assert!(v.dirs().any(|p| p == "dir"));

        fs::write(d.path().join("a.md"), "[[New Note]]").unwrap();
        assert!(v.reload("a.md"));
        assert!(!v.reload("a.md"));
        assert_eq!(v.backlinks("dir/New Note.md").len(), 1);
        fs::remove_file(d.path().join("a.md")).unwrap();
        assert!(v.reload("a.md"));
        assert!(v.note("a.md").is_none());
    }

    #[test]
    fn merge_moves_text_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let w = |p: &str, t: &str| {
            let abs = dir.path().join(p);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(abs, t).unwrap();
        };
        w(
            "a/src.md",
            "---\ntags: [x]\n---\n# 元\n画像 ![](pic.png) と [[target]] と [[src]]\n",
        );
        w("a/pic.png", "png");
        w("b/target.md", "# 先\n本文\n");
        w(
            "other.md",
            "[[src]] / [[src|別名]] / [[src#元]] / [md](a/src.md)\n",
        );
        let mut v = Vault::open(dir.path()).unwrap();
        let updated = v.merge("a/src.md", "b/target.md").unwrap();
        assert_eq!(updated.updated, ["b/target.md", "other.md"]);
        let target = fs::read_to_string(dir.path().join("b/target.md")).unwrap();
        // 結合元の frontmatter は外し、相対パスのリンクは結合先の場所から直す
        assert_eq!(
            target,
            "# 先\n本文\n\n# 元\n画像 ![](../a/pic.png) と [[target]] と [[target]]\n"
        );
        let other = fs::read_to_string(dir.path().join("other.md")).unwrap();
        assert_eq!(
            other,
            "[[target]] / [[target|別名]] / [[target#元]] / [md](b/target.md)\n"
        );
        // 結合元のファイルは呼び出し側で消す
        assert!(dir.path().join("a/src.md").exists());
        assert!(v.merge("b/target.md", "b/target.md").is_err());
    }

    #[test]
    fn rename_updates_links() {
        let (d, mut v) = vault(&[
            (
                "a.md",
                "[[old]] [[old#h|alias]] [m](notes/old.md) ![[pic.png]]",
            ),
            ("notes/old.md", "[[a]] [rel](../a.md)"),
            ("pic.png", ""),
        ]);
        let updated = v.rename("notes/old.md", "archive/New Name").unwrap();
        assert_eq!(updated.updated, ["a.md"]);
        let a = fs::read_to_string(d.path().join("a.md")).unwrap();
        assert_eq!(
            a,
            "[[New Name]] [[New Name#h|alias]] [m](archive/New%20Name.md) ![[pic.png]]"
        );
        assert_eq!(
            v.note("archive/New Name.md").unwrap().text,
            "[[a]] [rel](../a.md)"
        );
        assert_eq!(v.backlinks("archive/New Name.md").len(), 1);

        v.rename("pic.png", "img/photo.png").unwrap();
        assert!(v.note("a.md").unwrap().text.ends_with("![[photo.png]]"));
    }

    #[test]
    fn overwrites_are_kept_in_history() {
        let (d, mut v) = vault(&[("a.md", "first")]);
        v.write_note("a.md", "second").unwrap();
        v.write_note("a.md", "second").unwrap();
        let versions = history::list(d.path(), "a.md");
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].read().unwrap(), "first");
        // 履歴は索引に載らない
        assert_eq!(v.note_count(), 1);
        v.rename("a.md", "b").unwrap();
        assert_eq!(history::list(d.path(), "b.md").len(), 1);
        assert_eq!(v.disk_text("b.md").as_deref(), Some("second"));
    }

    #[test]
    fn unlinked_mentions() {
        let (_d, mut v) = vault(&[
            ("Rust Notes.md", "---\naliases: [ラスト]\n---\nbody"),
            (
                "a.md",
                "I like rust notes a lot.\nAlready [[Rust Notes]] linked.\n`Rust Notes` in code\nラストの話 and TrustNotes rust notesy",
            ),
            ("b.md", "```\nRust Notes\n```\n[Rust Notes](Rust%20Notes.md)"),
            ("Go.md", "go go"),
        ]);
        let m = v.unlinked_mentions("Rust Notes.md");
        let found: Vec<(&str, usize, &str)> = m
            .iter()
            .map(|m| (m.source.as_str(), m.line, m.text.as_str()))
            .collect();
        assert_eq!(found, [("a.md", 0, "rust notes"), ("a.md", 3, "ラスト")]);
        assert_eq!(&m[0].context[m[0].column..][..10], "rust notes");
        // 短い名前は対象外
        assert!(v.unlinked_mentions("Go.md").is_empty());

        let text = v.note("a.md").unwrap().text.clone();
        let linked = v.link_mention_text(&text, &m[0], "Rust Notes.md").unwrap();
        assert!(linked.starts_with("I like [[Rust Notes|rust notes]] a lot."));
        let linked = v.link_mention_text(&linked, &m[1], "Rust Notes.md");
        assert!(linked.is_none(), "範囲がずれたら書き換えない");
        v.write_note(
            "a.md",
            &v.link_mention_text(&text, &m[1], "Rust Notes.md").unwrap(),
        )
        .unwrap();
        assert!(v
            .note("a.md")
            .unwrap()
            .text
            .contains("[[Rust Notes|ラスト]]の話"));
        assert_eq!(v.unlinked_mentions("Rust Notes.md").len(), 1);
    }

    #[test]
    fn tags_can_be_renamed() {
        let (_d, mut v) = vault(&[
            (
                "a.md",
                "---\ntags: [proj, other]\n---\n#proj と #Proj/sub と #project と `#proj`",
            ),
            ("b.md", "---\ntags: proj/x keep\n---\nbody"),
            ("c.md", "#other"),
        ]);
        let changed = v.rename_tag("#proj", "work").unwrap();
        assert_eq!(changed.updated, ["a.md", "b.md"]);
        assert_eq!(
            v.note("a.md").unwrap().text,
            "---\ntags:\n  - work\n  - other\n---\n#work と #work/sub と #project と `#proj`"
        );
        assert!(v
            .note("b.md")
            .unwrap()
            .text
            .starts_with("---\ntags: work/x, keep\n"));
        assert!(v.tags().contains_key("work/sub"));
        assert!(v.rename_tag("x", "a b").is_err());
    }

    #[test]
    fn refresh_reloads_changed_notes() {
        let (d, mut v) = vault(&[("a.md", "x"), ("b.md", "[[a]]")]);
        assert_eq!(v.refresh(), 0);
        fs::write(d.path().join("c.md"), "[[a]]").unwrap();
        fs::remove_file(d.path().join("b.md")).unwrap();
        assert_eq!(v.refresh(), 2);
        assert!(v.note("c.md").is_some() && v.note("b.md").is_none());
        assert_eq!(v.backlinks("a.md").len(), 1);
    }

    #[test]
    fn attachments() {
        let (d, mut v) = vault(&[("notes/a.md", "")]);
        assert_eq!(v.attachment_path("notes/a.md", "p.png"), "p.png");
        v.write_file("p.png", b"x").unwrap();
        assert_eq!(v.attachment_path("notes/a.md", "p.png"), "p 1.png");
        assert_eq!(v.resolve_file("p.png", "notes/a.md"), Some("p.png"));
        assert!(v.write_file("x.md", b"").is_err());
        fs::create_dir_all(d.path().join(".obsidian")).unwrap();
        let set = |value: &str| {
            let json = format!(r#"{{"attachmentFolderPath":"{value}"}}"#);
            fs::write(d.path().join(".obsidian/app.json"), json).unwrap();
        };
        set("./");
        assert_eq!(v.attachment_path("notes/a.md", "p.png"), "notes/p.png");
        set("./img");
        assert_eq!(v.attachment_path("notes/a.md", "p.png"), "notes/img/p.png");
        set("assets");
        assert_eq!(v.attachment_path("notes/a.md", "p.png"), "assets/p.png");
    }

    #[test]
    fn rename_folder() {
        let (_d, mut v) = vault(&[
            ("a.md", "[[proj/x]] [[y]] [l](proj/y.md)"),
            ("proj/x.md", "[l](y.md) [l](../a.md)"),
            ("proj/y.md", ""),
        ]);
        v.rename("proj", "done/proj2").unwrap();
        assert_eq!(
            v.note("a.md").unwrap().text,
            "[[done/proj2/x]] [[y]] [l](done/proj2/y.md)"
        );
        assert_eq!(
            v.note("done/proj2/x.md").unwrap().text,
            "[l](y.md) [l](../../a.md)"
        );
        assert!(v.rename("done", "done/proj2/in").is_err());
    }

    #[test]
    fn daily() {
        let (d, mut v) = vault(&[("a.md", "")]);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        assert_eq!(v.daily_path(date), "2026-01-05.md");
        fs::create_dir_all(d.path().join(".obsidian")).unwrap();
        fs::write(
            d.path().join(".obsidian/daily-notes.json"),
            r#"{"folder":"Daily","format":"YYYY/MM-DD"}"#,
        )
        .unwrap();
        assert_eq!(v.daily_path(date), "Daily/2026/01-05.md");
        let rel = v.daily().unwrap();
        assert!(v.note(&rel).is_some());

        // テンプレートの指定があれば、新しく作るデイリーノートに展開する
        fs::write(
            d.path().join(".obsidian/daily-notes.json"),
            r#"{"folder":"Daily","format":"YYYY-MM-DD","template":"tpl/日記"}"#,
        )
        .unwrap();
        fs::write(
            d.path().join(".obsidian/templates.json"),
            r#"{"folder":"tpl"}"#,
        )
        .unwrap();
        v.write_note("tpl/日記.md", "# {{title}}\n- ").unwrap();
        assert_eq!(v.templates(), ["tpl/日記.md"]);
        assert_eq!(v.find_template("日記"), Some("tpl/日記.md"));
        let rel = v.daily().unwrap();
        let title = rel.trim_start_matches("Daily/").trim_end_matches(".md");
        assert_eq!(v.note(&rel).unwrap().text, format!("# {title}\n- "));
    }

    #[test]
    fn rename_property_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.md"), "---\nstat: a\n---\n").unwrap();
        fs::write(dir.path().join("b.md"), "---\nstat: b\nstatus: x\n---\n").unwrap();
        fs::write(dir.path().join("c.md"), "---\nstat: c\n---\n").unwrap();
        fs::write(dir.path().join("d.md"), "no props").unwrap();
        let mut v = Vault::open(dir.path()).unwrap();
        v.set_property_type("stat", crate::props::PropType::Text)
            .unwrap();
        let Rewritten {
            updated: done,
            skipped: failed,
        } = v
            .rename_property("stat", "status", &|p: &str| p == "c.md")
            .unwrap();
        assert_eq!(done, ["a.md"]);
        // b.md にはもう status がある
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "b.md");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.md")).unwrap(),
            "---\nstatus: a\n---\n"
        );
        // 除いたノートは変えない
        assert_eq!(
            fs::read_to_string(dir.path().join("c.md")).unwrap(),
            "---\nstat: c\n---\n"
        );
        assert_eq!(
            v.property_types().get("status"),
            Some(&crate::props::PropType::Text)
        );
        assert!(v.rename_property("stat", "a:b", &|_: &str| false).is_err());
    }

    #[test]
    fn property_types_round_trip() {
        use crate::props::PropType;
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.md"),
            "---\ndue: 2026-01-01\ndone: true\n---\n",
        )
        .unwrap();
        fs::write(dir.path().join("b.md"), "---\ndue: 2026-02-01\n---\n").unwrap();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::write(
            dir.path().join(".obsidian/types.json"),
            r#"{"types": {"done": "checkbox"}, "other": 1}"#,
        )
        .unwrap();
        let v = Vault::open(dir.path()).unwrap();
        assert_eq!(v.property_types().get("done"), Some(&PropType::Checkbox));
        v.set_property_type("due", PropType::Date).unwrap();
        let types = v.property_types();
        assert_eq!(types.get("due"), Some(&PropType::Date));
        assert_eq!(types.get("done"), Some(&PropType::Checkbox));
        // ほかの項目は残る
        let raw = fs::read_to_string(dir.path().join(".obsidian/types.json")).unwrap();
        assert!(raw.contains("\"other\": 1"), "{raw}");
        assert_eq!(v.property_keys(), ["due", "done"]);
    }
}
