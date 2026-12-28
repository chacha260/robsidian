//! `rob` — vaultをシェルから照会・操作するCLI。
//!
//! 出力は1行1件のプレーンテキスト（`--json` でJSON）なので、
//! fzf / xargs / jq / nushell などにそのままパイプできる。

mod lint;
mod mcp;
mod serve;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use robsidian_core::{git, plugin, plugin_catalog, related, search, usercmd, Vault};
use serde_json::json;
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "rob", version, about = "Robsidian vault CLI")]
struct Cli {
    /// vaultのパス（省略時: $ROBSIDIAN_VAULT → 親を辿って .obsidian/.robsidian のあるフォルダ → カレント）
    #[arg(short, long, global = true, env = "ROBSIDIAN_VAULT")]
    vault: Option<PathBuf>,
    /// JSONで出力する
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// ノートを一覧する
    List,
    /// ノート名をあいまい検索する
    Find {
        query: String,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// 全文検索（空白区切りAND、OR、-除外、( )、"フレーズ"、/正規表現/、tag:名前、file:文字列、line:(…) など）
    Search {
        query: Vec<String>,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
    },
    /// ノートの本文を出力する
    Cat { note: String },
    /// このノートにリンクしているノート
    Backlinks { note: String },
    /// 直接はリンクしていないが関係の深いノート（共通のリンク先・リンク元・タグの重なりで順位付け）
    Related {
        note: String,
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
    },
    /// このノートの名前がリンクにならずに書かれている箇所（未リンクの言及）
    Mentions {
        note: String,
        /// 見つかった言及をすべて `[[リンク]]` に書き換える
        #[arg(long)]
        link: bool,
    },
    /// タスクの一覧（既定は未完了。条件は search と同じ書き方で、due:overdue なども使える）
    Tasks {
        query: Vec<String>,
        /// 完了したタスクも含める
        #[arg(short, long)]
        all: bool,
        /// 完了したタスクだけ
        #[arg(long)]
        done: bool,
    },
    /// 条件でノートやタスクを探す（rob-query ブロックと同じ書き方。例: "tag:project sort:mtime limit:10"）
    Query { query: Vec<String> },
    /// このノートから出ているリンク
    Links { note: String },
    /// タグ一覧。タグを指定するとそのタグを持つノート
    Tags { tag: Option<String> },
    /// 孤立ノート（リンクの出入りが無いノート）
    Orphans,
    /// リンク先が存在しないリンク
    Unresolved,
    /// ノートを作成する（本文は --content か標準入力 `-`）
    New {
        name: String,
        #[arg(short, long, allow_hyphen_values = true)]
        content: Option<String>,
        /// テンプレート名（テンプレートフォルダ内のノート）。本文の前に展開する
        #[arg(short, long)]
        template: Option<String>,
    },
    /// テンプレートの一覧
    Templates,
    /// 今日のデイリーノートを（無ければ作って）パスを表示する
    Daily {
        /// 追記するテキスト
        #[arg(short, long, allow_hyphen_values = true)]
        append: Option<String>,
    },
    /// ノートやフォルダを移動/改名し、vault内のリンクを追従させる
    Mv { from: String, to: String },
    /// リンクグラフを出力する
    Graph {
        #[arg(short, long, value_enum, default_value_t = GraphFormat::Dot)]
        format: GraphFormat,
    },
    /// vaultの統計
    Stats,
    /// リンク切れ・埋め込み先なし・曖昧なリンクなどを報告する（エラーがあれば終了コード1）
    Lint {
        /// 孤立ノートも警告する
        #[arg(long)]
        orphans: bool,
        /// どこからも使われていない添付ファイルも警告する
        #[arg(long)]
        unused_files: bool,
        /// 警告もエラーとして扱う（終了コード1にする）
        #[arg(long)]
        strict: bool,
    },
    /// vaultを静的なHTMLサイトとして書き出す（`--note` なら、1つのノートを1つのHTMLファイルに）
    Export {
        /// 書き出し先のフォルダ（`--note` のときはファイル）
        out: PathBuf,
        /// 空でないフォルダや、すでにあるファイルにも書き出す
        #[arg(long)]
        force: bool,
        /// このノートだけを、画像も入れた1つのHTMLファイルにする（ブラウザで開いて印刷できる）
        #[arg(long)]
        note: Option<String>,
    },
    /// すべてのノートの本文を置き換える（既定は変わる行を見せるだけ。`--write` で書き換える）
    Replace {
        #[arg(allow_hyphen_values = true)]
        search: String,
        #[arg(allow_hyphen_values = true)]
        with: String,
        /// 正規表現で探す（置き換え後の文字に `$1` などが使える）
        #[arg(short = 'E', long)]
        regex: bool,
        /// 大文字小文字を区別する
        #[arg(short, long)]
        case: bool,
        /// このフォルダの下だけ
        #[arg(short, long, default_value = "")]
        folder: String,
        /// 書き換える（元の内容は履歴に残る）
        #[arg(short, long)]
        write: bool,
    },
    /// タグを改名する（本文の #タグ と子タグ、frontmatterの tags）
    TagRename { old: String, new: String },
    /// 見出しを改名し、その見出しへのリンクを追従させる
    HeadingRename {
        note: String,
        old: String,
        new: String,
    },
    /// UTF-8 でないノート（Shift_JIS など）を UTF-8 に変換する。元のファイルの写しを残す
    ToUtf8 {
        note: String,
        /// 元の文字コード（Shift_JIS、EUC-JP、UTF-16LE など）。省くと推定する
        #[arg(long)]
        from: Option<String>,
    },
    /// 標準入出力で、1行1リクエストのJSONに答え続ける（エディタ連携用）
    Serve,
    /// MCPサーバーとして動く（AIアシスタントから vault を検索・読み書きできるようにする）
    Mcp,
    /// Bases（.base ファイル）を表にして出力する（タブ区切り。--json でJSON）
    Base {
        /// .base ファイル（vault内のパスか名前）
        file: String,
        /// ビューの名前（省略時は最初のビュー）
        #[arg(long)]
        view: Option<String>,
    },
    /// プラグイン（.robsidian/plugins）の一覧と、画面なしでの実行（プラグインを作るときの確かめに）
    Plugin {
        #[command(subcommand)]
        action: PluginCmd,
    },
    /// ユーザーコマンド（.robsidian/commands.toml）を実行する。名前を省くと一覧
    Run {
        name: Option<String>,
        /// このノートについて実行する（ROB_NOTE などに入る。input = "note" なら本文を標準入力に渡す）
        #[arg(short, long)]
        note: Option<String>,
    },
    /// リモートの変更を取り込む（git pull --rebase。競合したら取り消して元に戻す）
    Pull,
    /// こちらのコミットをリモートへ送る（git push）
    Push,
    /// vault以下の変更をgitにコミットする（スナップショット）
    Snapshot {
        /// コミットメッセージ（省略時は日時）
        #[arg(short, long)]
        message: Option<String>,
    },
}

#[derive(Subcommand)]
enum PluginCmd {
    /// プラグインの一覧（読めなかったものは理由も）
    List,
    /// プラグインの一覧（catalog.json）から探す
    Search {
        /// 名前・id・説明に含む語（省くとすべて）
        query: Vec<String>,
        /// 一覧の URL（省くと環境変数 ROB_PLUGIN_CATALOG）
        #[arg(long)]
        catalog: Option<String>,
    },
    /// プラグインの一覧から入れる（同じ id があれば置き換える。使う前の許可は別に要る）
    Install {
        id: String,
        /// 一覧の URL（省くと環境変数 ROB_PLUGIN_CATALOG）
        #[arg(long)]
        catalog: Option<String>,
    },
    /// プラグインを1回呼び、返した JSON をそのまま出す
    Run {
        /// プラグインの id（フォルダ名）
        plugin: String,
        /// command / codeblock / panel / event / completion
        kind: String,
        /// command・panel・completion の id、codeblock の言語、event の save / open
        id: String,
        /// このノートについて呼ぶ（本文もリクエストに入れる）
        #[arg(short, long)]
        note: Option<String>,
        /// コードブロックの中身、選択範囲、補完で入力した語（省くと、標準入力がつながっていればそこから読む）
        #[arg(long)]
        text: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum GraphFormat {
    Dot,
    Json,
}

fn find_vault(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let cwd = std::env::current_dir()?;
    let mut dir = cwd.as_path();
    loop {
        if dir.join(".obsidian").is_dir() || dir.join(".robsidian").is_dir() {
            return Ok(dir.to_path_buf());
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => return Ok(cwd),
        }
    }
}

/// まとめての書き換えで飛ばしたノートを、理由つきで標準エラーに出す
fn print_skipped(skipped: &[(String, String)]) {
    for (path, why) in skipped {
        eprintln!("skipped {path}: {why}");
    }
}

/// パスでも名前でも指定できるようにする。
fn note_arg(vault: &Vault, arg: &str) -> Result<String> {
    if vault.note(arg).is_some() {
        return Ok(arg.to_string());
    }
    vault
        .resolve(arg, "")
        .map(str::to_string)
        .with_context(|| format!("note not found: {arg}"))
}

struct Out {
    json: bool,
    w: std::io::BufWriter<std::io::StdoutLock<'static>>,
}

impl Out {
    fn lines<S: AsRef<str>>(&mut self, items: impl IntoIterator<Item = S>) -> Result<()> {
        if self.json {
            let v: Vec<String> = items.into_iter().map(|s| s.as_ref().to_string()).collect();
            return self.value(&json!(v));
        }
        for s in items {
            writeln!(self.w, "{}", s.as_ref())?;
        }
        Ok(())
    }

    fn value(&mut self, v: &serde_json::Value) -> Result<()> {
        serde_json::to_writer_pretty(&mut self.w, v)?;
        writeln!(self.w)?;
        Ok(())
    }
}

fn print_query(vault: &Vault, query: &str, out: &mut Out) -> Result<()> {
    for e in search::query_errors(query) {
        eprintln!("rob: 解釈できない条件を無視しました: {e}");
    }
    let today = chrono::Local::now().date_naive();
    match search::run_query(vault, query, today) {
        search::QueryResult::Tasks(tasks) if out.json => {
            out.value(&serde_json::to_value(&tasks)?)?
        }
        search::QueryResult::Tasks(tasks) => {
            for t in tasks {
                let mut due = t.task.due.map(|d| format!("  📅 {d}")).unwrap_or_default();
                if let Some(p) = t.task.priority {
                    due.push_str(&format!("  {}", p.symbol()));
                }
                if let Some(rule) = &t.task.recurrence {
                    due.push_str(&format!("  🔁 {rule}"));
                }
                if let Some(d) = t.task.done_date {
                    due.push_str(&format!("  ✅ {d}"));
                }
                writeln!(
                    out.w,
                    "{}:{}: [{}] {}{due}",
                    t.path,
                    t.task.line + 1,
                    t.task.status,
                    t.task.text
                )?;
            }
        }
        search::QueryResult::Notes(hits) if out.json => out.value(&serde_json::to_value(&hits)?)?,
        search::QueryResult::Notes(hits) => out.lines(hits.iter().map(|h| &h.path))?,
    }
    Ok(())
}

/// 検索条件の `-語`（除外）が、オプションと間違われないようにする目印
const EXCLUDE: char = '\u{1}';

/// `rob search 魚 -猫` の `-猫` を、そのまま検索条件として渡す。決まったオプション（`-n` など）と
/// `--` で始まるもの、`--` より後ろには触らない
fn keep_exclusions(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut command = false;
    let mut raw = false;
    args.into_iter()
        .map(|a| {
            let Some(s) = a.to_str() else { return a };
            command |= matches!(s, "search" | "query" | "tasks");
            raw |= s == "--";
            let option = s.starts_with("--")
                || matches!(s, "-" | "-n" | "-v" | "-h" | "-a" | "-V")
                || s.strip_prefix("-n")
                    .is_some_and(|r| r.trim_start_matches('=').parse::<usize>().is_ok());
            if command && !raw && s.starts_with('-') && !option {
                return format!("{EXCLUDE}{s}").into();
            }
            a
        })
        .collect()
}

/// 検索条件の引数を1つにつなげる
fn join_query(query: &[String]) -> String {
    query.join(" ").replace(EXCLUDE, "")
}

/// タスクの状態の条件を足す。条件に `task:` があれば、それに任せる
fn task_query(status: &str, query: &str) -> String {
    if query.contains("task:") {
        query.to_string()
    } else {
        // `A OR B` も、まとめて絞り込みにかける
        format!("{status} ({query})")
    }
}

fn main() {
    let cli = Cli::parse_from(keep_exclusions(std::env::args_os().collect()));
    if let Err(e) = run(cli) {
        // `rob list | head` のようにパイプ先が先に閉じたのはエラー扱いしない
        if e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
        {
            return;
        }
        eprintln!("rob: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let mut vault = Vault::open(find_vault(cli.vault)?)?;
    let mut out = Out {
        json: cli.json,
        w: std::io::BufWriter::new(std::io::stdout().lock()),
    };

    match cli.cmd {
        Cmd::List => out.lines(vault.notes().map(|n| &n.path))?,
        Cmd::Find { query, limit } => out.lines(search::fuzzy(&vault, &query, limit))?,
        Cmd::Search { query, limit } => {
            let query = join_query(&query);
            for e in search::query_errors(&query) {
                eprintln!("rob: 解釈できない条件を無視しました: {e}");
            }
            let hits = search::search(&vault, &query, limit);
            if out.json {
                out.value(&serde_json::to_value(&hits)?)?;
            } else {
                // grep互換の `path:line:text`
                for h in &hits {
                    if h.lines.is_empty() {
                        writeln!(out.w, "{}", h.path)?;
                    }
                    for l in &h.lines {
                        writeln!(out.w, "{}:{}:{}", h.path, l.line + 1, l.text)?;
                    }
                }
            }
        }
        Cmd::Cat { note } => {
            let rel = note_arg(&vault, &note)?;
            let text = &vault.note(&rel).context("note vanished")?.text;
            out.w.write_all(text.as_bytes())?;
        }
        Cmd::Related { note, limit } => {
            let rel = note_arg(&vault, &note)?;
            let found = related::related(&vault, &rel, limit);
            if out.json {
                out.value(&serde_json::to_value(&found)?)?;
            } else {
                out.lines(found.iter().map(|r| format!("{:.2}\t{}", r.score, r.path)))?;
            }
        }
        Cmd::Backlinks { note } => {
            let rel = note_arg(&vault, &note)?;
            let links = vault.backlinks(&rel);
            if out.json {
                let v: Vec<_> = links
                    .iter()
                    .map(|b| json!({"source": b.source, "line": b.line + 1, "context": vault.line(&b.source, b.line)}))
                    .collect();
                out.value(&json!(v))?;
            } else {
                for b in links {
                    let context = vault.line(&b.source, b.line);
                    writeln!(out.w, "{}:{}:{context}", b.source, b.line + 1)?;
                }
            }
        }
        Cmd::Mentions { note, link } => {
            let rel = note_arg(&vault, &note)?;
            let mentions = vault.unlinked_mentions(&rel);
            if link {
                // 後ろから書き換えると、同じノート内の前の範囲がずれない
                let mut changed: Vec<String> = Vec::new();
                let mut linked = 0;
                for m in mentions.iter().rev() {
                    let Some(text) = vault.note(&m.source).map(|n| n.text.clone()) else {
                        continue;
                    };
                    if let Some(new) = vault.link_mention_text(&text, m, &rel) {
                        if let Err(e) = vault.write_note(&m.source, &new) {
                            eprintln!("skipped {}: {e:#}", m.source);
                            continue;
                        }
                        linked += 1;
                        if !changed.contains(&m.source) {
                            changed.push(m.source.clone());
                        }
                    }
                }
                eprintln!("linked {} mentions in {} notes", linked, changed.len());
                out.lines(changed)?;
            } else if out.json {
                out.value(&serde_json::to_value(&mentions)?)?;
            } else {
                for m in &mentions {
                    writeln!(out.w, "{}:{}:{}", m.source, m.line + 1, m.context)?;
                }
            }
        }
        Cmd::Tasks { query, all, done } => {
            let status = if done {
                "task:done"
            } else if all {
                "task:any"
            } else {
                "task:todo"
            };
            let q = task_query(status, &join_query(&query));
            print_query(&vault, &q, &mut out)?;
        }
        Cmd::Query { query } => print_query(&vault, &join_query(&query), &mut out)?,
        Cmd::Links { note } => {
            let rel = note_arg(&vault, &note)?;
            let links = vault.outgoing(&rel);
            if out.json {
                let v: Vec<_> = links
                    .iter()
                    .map(|(l, dst)| json!({"target": l.target, "resolved": dst, "line": l.line + 1, "embed": l.embed}))
                    .collect();
                out.value(&json!(v))?;
            } else {
                for (l, dst) in links {
                    match dst {
                        Some(d) => writeln!(out.w, "{d}")?,
                        None => writeln!(out.w, "{}\t(unresolved)", l.target)?,
                    }
                }
            }
        }
        Cmd::Tags { tag: None } => {
            let tags = vault.tags();
            if out.json {
                out.value(&serde_json::to_value(&tags)?)?;
            } else {
                for (tag, notes) in tags {
                    writeln!(out.w, "{}\t{tag}", notes.len())?;
                }
            }
        }
        Cmd::Tags { tag: Some(tag) } => {
            let hits = search::search(&vault, &format!("tag:{tag}"), usize::MAX);
            out.lines(hits.iter().map(|h| &h.path))?;
        }
        Cmd::Orphans => out.lines(vault.orphans())?,
        Cmd::Unresolved => {
            if out.json {
                out.value(&serde_json::to_value(vault.unresolved())?)?;
            } else {
                for (target, sources) in vault.unresolved() {
                    writeln!(out.w, "{target}\t{}", sources.join(", "))?;
                }
            }
        }
        Cmd::New {
            name,
            content,
            template,
        } => {
            let content = match content.as_deref() {
                Some("-") => {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
                Some(c) => c.to_string(),
                None => String::new(),
            };
            let content = match template {
                Some(t) => {
                    let tpl = vault
                        .find_template(&t)
                        .with_context(|| format!("template not found: {t}"))?
                        .to_string();
                    let title = name
                        .rsplit('/')
                        .next()
                        .unwrap_or(&name)
                        .trim_end_matches(".md");
                    let body = vault.render_template(&tpl, title).unwrap_or_default();
                    body + &content
                }
                None => content,
            };
            let rel = vault.create_note(&name, &content)?;
            out.lines([vault.abs(&rel).display().to_string()])?;
        }
        Cmd::Templates => out.lines(vault.templates())?,
        Cmd::Daily { append } => {
            let rel = vault.daily()?;
            if let Some(text) = append {
                let mut body = vault.note(&rel).map(|n| n.text.clone()).unwrap_or_default();
                if !body.is_empty() && !body.ends_with('\n') {
                    body.push('\n');
                }
                body.push_str(&text);
                body.push('\n');
                vault.write_note(&rel, &body)?;
            }
            out.lines([vault.abs(&rel).display().to_string()])?;
        }
        Cmd::Mv { from, to } => {
            let from = if vault.abs(&from).exists() {
                from
            } else {
                note_arg(&vault, &from)?
            };
            let done = vault.rename(&from, &to)?;
            if out.json {
                out.value(&json!(done))?;
            } else {
                eprintln!(
                    "moved {from} -> {to} ({} notes updated)",
                    done.updated.len()
                );
                print_skipped(&done.skipped);
                out.lines(done.updated)?;
            }
        }
        Cmd::Graph { format } => {
            let edges = vault.edges();
            match format {
                GraphFormat::Json => {
                    let nodes: Vec<_> = vault.notes().map(|n| &n.path).collect();
                    out.value(&json!({ "nodes": nodes, "edges": edges }))?;
                }
                GraphFormat::Dot => {
                    let q =
                        |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
                    writeln!(out.w, "digraph vault {{")?;
                    for n in vault.notes() {
                        writeln!(out.w, "  {} [label={}];", q(&n.path), q(&n.name))?;
                    }
                    for (a, b) in edges {
                        writeln!(out.w, "  {} -> {};", q(a), q(b))?;
                    }
                    writeln!(out.w, "}}")?;
                }
            }
        }
        Cmd::Lint {
            orphans,
            unused_files,
            strict,
        } => {
            let mut issues = lint::run(&vault, orphans);
            if unused_files {
                issues.extend(lint::unused_files(&vault));
            }
            let errors = issues
                .iter()
                .filter(|i| i.level == lint::Level::Error)
                .count();
            let warnings = issues.len() - errors;
            if out.json {
                out.value(&serde_json::to_value(&issues)?)?;
            } else {
                for i in &issues {
                    let level = match i.level {
                        lint::Level::Error => "error",
                        lint::Level::Warning => "warning",
                    };
                    writeln!(
                        out.w,
                        "{}:{}: {level}[{}]: {}",
                        i.path, i.line, i.code, i.message
                    )?;
                }
            }
            out.w.flush()?;
            eprintln!("{errors}件のエラー、{warnings}件の警告");
            if errors > 0 || (strict && warnings > 0) {
                std::process::exit(1);
            }
        }
        Cmd::Export {
            out: dest,
            force,
            note: Some(note),
        } => {
            let rel = note_arg(&vault, &note)?;
            if dest.exists() && !force {
                bail!(
                    "{} はすでにあります（上書きするなら --force）",
                    dest.display()
                );
            }
            let html = robsidian_core::export::single(&vault, &rel)?;
            std::fs::write(&dest, html)
                .with_context(|| format!("failed to write {}", dest.display()))?;
            eprintln!("{rel} を {} に書き出しました", dest.display());
        }
        Cmd::Export {
            out: dest,
            force,
            note: None,
        } => {
            let n = robsidian_core::export::run(&vault, &dest, force)?;
            eprintln!("{n}ページを {} に書き出しました", dest.display());
        }
        Cmd::Replace {
            search,
            with,
            regex,
            case,
            folder,
            write,
        } => {
            use robsidian_core::replace;
            let query = replace::Query {
                text: search,
                case,
                regex,
            };
            let plans = replace::plan(&vault, &query, &with, &folder)
                .map_err(|e| anyhow::anyhow!("正規表現の誤り: {e}"))?;
            let count: usize = plans.iter().map(|p| p.hits.len()).sum();
            if write {
                let changes = plans.iter().filter_map(|p| p.change(|_| true)).collect();
                let (_, done) = replace::write(&mut vault, changes);
                if out.json {
                    out.value(&json!(done))?;
                } else {
                    eprintln!("{}件のノートを書き換えました", done.updated.len());
                    print_skipped(&done.skipped);
                    out.lines(done.updated)?;
                }
            } else if out.json {
                let v: Vec<_> = plans
                    .iter()
                    .flat_map(|p| p.hits.iter().map(move |h| (p, h)))
                    .map(|(p, h)| {
                        json!({"path": p.path, "line": h.line + 1,
                               "old": p.text[h.range.clone()], "new": h.with})
                    })
                    .collect();
                out.value(&json!(v))?;
            } else {
                for p in &plans {
                    for h in &p.hits {
                        let (before, after) = p.around(h);
                        let old = &p.text[h.range.clone()];
                        for (mark, middle) in [('-', old), ('+', h.with.as_str())] {
                            for line in format!("{before}{middle}{after}").lines() {
                                writeln!(out.w, "{}:{}:{mark} {line}", p.path, h.line + 1)?;
                            }
                        }
                    }
                }
                out.w.flush()?;
                eprintln!(
                    "{}件のノートの{count}か所が変わります（書き換えるには --write）",
                    plans.len()
                );
            }
        }
        Cmd::TagRename { old, new } => {
            let done = vault.rename_tag(&old, &new)?;
            eprintln!("{}件のノートを書き換えました", done.updated.len());
            print_skipped(&done.skipped);
            out.lines(done.updated)?;
        }
        Cmd::HeadingRename { note, old, new } => {
            let rel = note_arg(&vault, &note)?;
            let headings = &vault.note(&rel).context("not found")?.parsed.headings;
            let i = robsidian_core::block::find_heading(headings, &old)
                .with_context(|| format!("見出しがありません: {old}"))?;
            let line = headings[i].line;
            let done = vault.rename_heading(&rel, line, &new)?;
            eprintln!("{}件のノートを書き換えました", done.updated.len());
            print_skipped(&done.skipped);
            out.lines(done.updated)?;
        }
        Cmd::ToUtf8 { note, from } => {
            let rel = note_arg(&vault, &note)?;
            let done = vault.to_utf8(&rel, from.as_deref())?;
            eprintln!("{rel} を {} から UTF-8 に変換しました", done.encoding);
            if done.lossy {
                eprintln!("読めない文字があり、� に置き換えました");
            }
            eprintln!("元のファイルの写し: {}", done.backup.display());
        }
        Cmd::Serve => {
            out.w.flush()?;
            return serve::run(vault);
        }
        Cmd::Base { file, view } => {
            let rel = vault
                .resolve_file(&file, "")
                .or_else(|| vault.resolve_file(&format!("{file}.base"), ""))
                .map(str::to_string)
                .with_context(|| format!("Base が見つかりません: {file}"))?;
            let yaml = std::fs::read_to_string(vault.abs(&rel))?;
            let base = robsidian_core::bases::parse(&yaml)?;
            let table = robsidian_core::bases::run(&vault, &base, view.as_deref())?;
            if out.json {
                let rows: Vec<_> = table
                    .rows
                    .iter()
                    .map(|r| {
                        let cells: serde_json::Map<String, serde_json::Value> = table
                            .columns
                            .iter()
                            .zip(&r.cells)
                            .map(|((k, _), c)| (k.clone(), json!(c)))
                            .collect();
                        json!({ "path": r.path, "cells": cells })
                    })
                    .collect();
                out.value(&json!({ "view": table.view, "total": table.total, "rows": rows }))?;
            } else {
                let header: Vec<&str> = table.columns.iter().map(|(_, n)| n.as_str()).collect();
                out.lines(
                    std::iter::once(header.join("\t"))
                        .chain(table.rows.iter().map(|r| r.cells.join("\t"))),
                )?;
            }
        }
        Cmd::Mcp => {
            out.w.flush()?;
            return mcp::run(vault);
        }
        Cmd::Plugin { action } => {
            let (plugins, broken) = plugin::discover(vault.root());
            let catalog_url = |c: Option<String>| -> Result<String> {
                c.or_else(|| std::env::var("ROB_PLUGIN_CATALOG").ok())
                    .filter(|c| !c.trim().is_empty())
                    .context("一覧の URL を --catalog か ROB_PLUGIN_CATALOG で指定してください")
            };
            match action {
                PluginCmd::Search { query, catalog } => {
                    let url = catalog_url(catalog)?;
                    let c = plugin_catalog::load(&url)?;
                    let hits = plugin_catalog::search(&c, &query.join(" "));
                    if out.json {
                        out.value(&serde_json::to_value(&hits)?)?;
                    } else {
                        out.lines(hits.iter().map(|e| {
                            format!(
                                "{}\t{}\t{}\t{}",
                                e.id,
                                e.name,
                                e.version.as_deref().unwrap_or("-"),
                                e.description.as_deref().unwrap_or("")
                            )
                        }))?;
                    }
                }
                PluginCmd::Install { id, catalog } => {
                    let url = catalog_url(catalog)?;
                    let c = plugin_catalog::load(&url)?;
                    let Some(entry) = c.plugins.iter().find(|e| e.id == id) else {
                        bail!("一覧にありません: {id}");
                    };
                    let dir = plugin_catalog::install(vault.root(), entry, &url)?;
                    eprintln!(
                        "{}（{}）を入れました: {}\n使う前に、Robsidian の設定の「プラグイン」で中身を確かめて許可してください。",
                        entry.name,
                        entry.id,
                        dir.display()
                    );
                }
                PluginCmd::List => {
                    if out.json {
                        let ok: Vec<_> = plugins
                            .iter()
                            .map(|p| {
                                json!({
                                    "id": p.id,
                                    "name": p.manifest.name,
                                    "version": p.manifest.version,
                                    "commands": p.manifest.command.iter().map(|c| &c.id).collect::<Vec<_>>(),
                                    "codeblocks": p.manifest.codeblock.iter().map(|c| &c.lang).collect::<Vec<_>>(),
                                    "panels": p.manifest.panel.iter().map(|c| &c.id).collect::<Vec<_>>(),
                                    "events": p.manifest.event.iter().map(|e| e.on.name()).collect::<Vec<_>>(),
                                })
                            })
                            .collect();
                        let bad: Vec<_> = broken
                            .iter()
                            .map(|(id, why)| json!({"id": id, "error": why}))
                            .collect();
                        out.value(&json!({"plugins": ok, "errors": bad}))?;
                    } else {
                        let mut lines = Vec::new();
                        for p in &plugins {
                            let m = &p.manifest;
                            let mut parts = Vec::new();
                            parts.extend(m.command.iter().map(|c| format!("command:{}", c.id)));
                            parts.extend(
                                m.codeblock.iter().map(|c| format!("codeblock:{}", c.lang)),
                            );
                            parts.extend(m.panel.iter().map(|c| format!("panel:{}", c.id)));
                            parts.extend(m.event.iter().map(|e| format!("event:{}", e.on.name())));
                            lines.push(format!("{}\t{}\t{}", p.id, m.name, parts.join(" ")));
                        }
                        for (id, why) in &broken {
                            lines.push(format!("{id}\t（読めません）{why}"));
                        }
                        out.lines(lines)?;
                    }
                }
                PluginCmd::Run {
                    plugin: id,
                    kind,
                    id: what,
                    note,
                    text,
                } => {
                    let Some(p) = plugins.iter().find(|p| p.id == id) else {
                        bail!("プラグインが見つかりません: {id}");
                    };
                    let Some(kind) = plugin::Kind::parse(&kind) else {
                        bail!(
                            "kind は command / codeblock / panel / event / completion のどれかです: {kind}"
                        );
                    };
                    // 標準入力を使うのはコードブロック（中身）とコマンド（選択範囲）だけ
                    let reads_stdin =
                        matches!(kind, plugin::Kind::Codeblock | plugin::Kind::Command);
                    let text = match text {
                        Some(t) => Some(t),
                        None if !reads_stdin || std::io::stdin().is_terminal() => None,
                        None => Some(std::io::read_to_string(std::io::stdin())?),
                    };
                    let mut req = plugin::Request::new(kind, &what, vault.root());
                    if let Some(n) = note.map(|n| note_arg(&vault, &n)).transpose()? {
                        req.note = Some(plugin::NoteInfo {
                            text: vault.note(&n).map(|x| x.text.clone()),
                            path: n,
                            selection: text.clone().filter(|_| kind == plugin::Kind::Command),
                            line: None,
                        });
                    }
                    match kind {
                        plugin::Kind::Codeblock => req.code = text,
                        // 補完は --text に入力した語（trigger の後）を渡す
                        plugin::Kind::Completion => req.prefix = Some(text.unwrap_or_default()),
                        _ => {}
                    }
                    let res = match p.manifest.mode {
                        plugin::Mode::Once => plugin::execute(p, &req)?,
                        // 常駐するプラグイン・WASM: 起動して1回だけ頼む（待つあいだの問い合わせにも答える）
                        plugin::Mode::Server | plugin::Mode::Wasm => {
                            let server = plugin::start_resident(p, vault.root())?;
                            plugin::request_blocking(server.as_ref(), &req, &mut vault)?
                        }
                    };
                    out.value(&serde_json::to_value(&res)?)?;
                }
            }
        }
        Cmd::Run { name, note } => {
            let list = usercmd::load(vault.root())?
                .map(|(_, l)| l)
                .unwrap_or_default();
            let Some(name) = name else {
                if out.json {
                    let v: Vec<_> = list
                        .iter()
                        .map(|c| json!({"name": c.name, "run": c.run, "key": c.key}))
                        .collect();
                    out.value(&json!(v))?;
                } else {
                    out.lines(list.iter().map(|c| format!("{}\t{}", c.name, c.run)))?;
                }
                return Ok(());
            };
            let Some(cmd) = list.iter().find(|c| c.name == name) else {
                bail!("ユーザーコマンドが見つかりません: {name}");
            };
            let note = note.map(|n| note_arg(&vault, &n)).transpose()?;
            let input = match (cmd.input, &note) {
                (usercmd::Input::Note, Some(n)) => {
                    vault.note(n).map_or_else(String::new, |n| n.text.clone())
                }
                (usercmd::Input::None, _) => String::new(),
                _ if std::io::stdin().is_terminal() => String::new(),
                _ => std::io::read_to_string(std::io::stdin())?,
            };
            let env = usercmd::Env { note, line: None };
            let done = usercmd::execute(cmd, vault.root(), &env, &input)?;
            out.w.write_all(done.stdout.as_bytes())?;
            eprint!("{}", done.stderr);
            if !done.success {
                out.w.flush()?;
                std::process::exit(1);
            }
        }
        Cmd::Pull | Cmd::Push => {
            if !git::is_repo(vault.root()) {
                bail!("vaultはgitのリポジトリの中にありません");
            }
            let msg = if matches!(cli.cmd, Cmd::Pull) {
                git::pull(vault.root())?
            } else {
                git::push(vault.root())?
            };
            eprintln!("{msg}");
        }
        Cmd::Snapshot { message } => {
            if !git::is_repo(vault.root()) {
                bail!("vaultはgitのリポジトリの中にありません");
            }
            let message = message.unwrap_or_else(snapshot_message);
            match git::snapshot(vault.root(), &message)? {
                Some(hash) => eprintln!("コミットしました: {hash} {message}"),
                None => eprintln!("コミットする変更はありません"),
            }
        }
        Cmd::Stats => {
            let links: usize = vault.notes().map(|n| n.parsed.links.len()).sum();
            let words: usize = vault
                .notes()
                .map(|n| n.text.split_whitespace().count())
                .sum();
            let stats = json!({
                "vault": vault.root().display().to_string(),
                "notes": vault.note_count(),
                "attachments": vault.files().count(),
                "links": links,
                "unresolved": vault.unresolved().len(),
                "orphans": vault.orphans().len(),
                "tags": vault.tags().len(),
                "words": words,
            });
            if out.json {
                out.value(&stats)?;
            } else if let Some(map) = stats.as_object() {
                for (k, v) in map {
                    let v = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                    writeln!(out.w, "{k:<12} {v}")?;
                }
            }
        }
    }
    out.w.flush()?;
    Ok(())
}

/// 既定のスナップショットのメッセージ
fn snapshot_message() -> String {
    format!(
        "スナップショット {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusions_are_not_options() {
        let query = |args: &[&str]| {
            let args = args.iter().map(Into::into).collect();
            let cli = Cli::try_parse_from(keep_exclusions(args)).unwrap();
            match cli.cmd {
                Cmd::Search { query, limit } => (join_query(&query), limit),
                _ => panic!(),
            }
        };
        assert_eq!(
            query(&["rob", "search", "魚", "-猫"]),
            ("魚 -猫".into(), 50)
        );
        assert_eq!(
            query(&["rob", "search", "-猫", "-n", "3", "魚"]),
            ("-猫 魚".into(), 3)
        );
        assert_eq!(query(&["rob", "search", "魚", "-n3"]), ("魚".into(), 3));
        assert_eq!(task_query("task:todo", "a OR b"), "task:todo (a OR b)");
        assert_eq!(task_query("task:todo", "task:done"), "task:done");
    }
}
