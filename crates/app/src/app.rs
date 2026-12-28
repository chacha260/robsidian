//! アプリ本体: 状態管理と画面全体のレイアウト。

use crate::access::Named as _;
use crate::commands::{Command, COMMANDS};
use crate::config::{Config, FileSort, ViewMode};
use crate::edit;
use crate::editor;
use crate::external::{self, GitEvent, TrustOutcome};
use crate::find;
use crate::fold::{self, Folds};
use crate::fonts;
use crate::graph::Graph;
use crate::history_view::{self, HistoryView};
use crate::hover::{self, PreviewHover};
use crate::math_view;
use crate::preview;
use crate::props_ui::PropsPanel;
use crate::replace_view::{self, ReplaceView};
use crate::settings::SettingsView;
use crate::sidebar;
use crate::unused_view::{self, UnusedView};
use crate::vim::{self, Vim};
use crate::workspace::{self, Workspace};
use chrono::Datelike as _;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{self, Align, Align2, Key, Layout, Modifiers, RichText, ScrollArea, TextEdit};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use notify::Watcher as _;
use robsidian_core::table::{self, Op};
use robsidian_core::uri;
use robsidian_core::usercmd::{self, Input, Output, UserCommand};
use robsidian_core::vault::{file_name, is_note_path, parent_dir};
use robsidian_core::{block, parse, search, Heading, Mention, NoteHit, Vault};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod dialogs;
mod editor_view;
mod find_bar;
mod notes;
mod panels;
mod panes_view;
mod requests;
mod runner;
#[path = "tree.rs"]
mod tree;

use editor_view::mermaid_images;
use notes::{sanitize_name, skipped_message};
pub use requests::Start;
use requests::{clipboard_html, vault_name};

/// 埋め込んだノートの、まだ測っていないときの高さと、描く高さの上限
const EMBED_ESTIMATE: f32 = 120.0;
const EMBED_MAX: f32 = 640.0;
const RESCAN_DELAY: Duration = Duration::from_millis(400);

/// 同じノートを開いている間、関連ノートを計算し直すまでの間隔
const RELATED_REFRESH: Duration = Duration::from_secs(5);

enum Action {
    Open(String, Option<usize>),
    OpenExternal(String),
    FollowLink {
        target: String,
        from: String,
    },
    /// カレンダーの日を押した
    Daily(chrono::NaiveDate),
    /// ペインの、そのノートのほかのタブを閉じる
    CloseOthers(usize, String),
    /// タブを固定する / 固定を外す
    TogglePin(String),
    /// ファイルやフォルダを、フォルダへ移す
    MoveFiles(Vec<String>, String),
    /// OS から落とされたファイルを、フォルダへ写す
    Import(Vec<PathBuf>, String),
    /// OS から落とされたファイルを、開いているノートに添付する
    Attach(Vec<PathBuf>),
    Duplicate(String),
    /// OS のファイル一覧で見せる
    RevealInOs(String),
    /// 残した検索を消す（番号）
    RemoveSearch(usize),
    /// ブロック（最初の行, 文）に `^id` を付ける
    MarkBlock {
        path: String,
        line: usize,
        text: String,
        id: String,
    },
    /// タブ（パス）を、元のペインから、そのペインの、そのタブの前（無ければ最後）に移す
    MoveTab(String, usize, usize, Option<String>),
    /// タブ（パス）を、元のペインから、そのペインの右（下）に落として新しいペインを作る
    SplitWith(String, usize, usize, crate::panes::Dir),
    /// そのペインのタブを表示する
    ActivateIn(usize, usize),
    /// そのペインのタブを閉じる（ほかのペインにも出ていれば、そのペインから除くだけ）
    CloseIn(usize, usize),
    /// プラグインに補完の候補を聞く（プラグイン, 補完の id, ノート, trigger の位置, 入力した語, 行）
    PluginComplete {
        plugin: String,
        id: String,
        path: String,
        start: usize,
        prefix: String,
        line: usize,
    },
    ClosePane(usize),
    /// すべてのノートでプロパティの名前を変える（元の名前, 新しい名前）
    RenameProperty(String, String),
    Search(String),
    /// vault 全体の置換を、検索の欄にこの文字を入れて開く
    ReplaceAll(String),
    Dialog(Dialog),
    OpenVault(PathBuf),
    Run(Command),
    History(String),
    Vim(vim::Cmd),
    /// タスクの完了状態を切り替える（ノートのパス, 行, タスクの本文）
    ToggleTask(String, usize, String),
    Toast(String),
    PasteImage(std::sync::Arc<egui::ColorImage>),
    /// 未リンクの言及をリンクにする（言及, リンク先のノート）
    LinkMentions(Vec<Mention>, String),
    ToggleBookmark(String),
    /// ユーザーコマンドを実行する（`UserCommands::list` の番号）
    RunUser(usize),
    /// スラッシュコマンド: (ノート, 入力した `/` のバイト位置)
    Slash(String, usize),
    /// 音声を再生する / 止める（vault内のパス）
    PlayAudio(String),
    /// プラグインのコマンドを実行する（プラグインの番号, コマンドの番号）
    RunPlugin(usize, usize),
    /// 新しいキャンバス・ベースを作って開く
    NewCanvas,
    NewBase,
}

enum Dialog {
    NewNote {
        dir: String,
        name: String,
        /// 新しいノートに展開するテンプレート
        template: Option<String>,
    },
    NewFolder {
        dir: String,
        name: String,
    },
    Rename {
        path: String,
        new: String,
    },
    Delete {
        paths: Vec<String>,
    },
    /// 複数のファイルやフォルダを、フォルダ `dir` へ移す
    MoveTo {
        paths: Vec<String>,
        dir: String,
    },
    /// 選択範囲（または見出しの節）を新しいノートに切り出す
    Extract {
        path: String,
        /// 切り出す範囲（バイト位置）と、そのときの本文の版
        range: std::ops::Range<usize>,
        version: u64,
        /// 見出しの節を切り出すときは、見出しの行を残す
        heading: bool,
        name: String,
    },
    /// `source` を `target` の末尾に結合する
    Merge {
        source: String,
        target: String,
    },
    SaveLayout {
        name: String,
    },
    /// タグ `old` を改名する
    RenameTag {
        old: String,
        new: String,
    },
    /// その日のデイリーノートを作る
    CreateDaily {
        date: chrono::NaiveDate,
        path: String,
    },
    /// 見出し `old`（`line` 行目）を改名し、リンクを追従させる
    RenameHeading {
        path: String,
        line: usize,
        old: String,
        new: String,
    },
    /// 表を挿入する（見出しを除く行数, 列数）
    InsertTable {
        rows: usize,
        columns: usize,
    },
    /// 検索の条件に名前を付けて残す
    SaveSearch {
        name: String,
        query: String,
    },
    /// UTF-8 でないノートを変換する
    ToUtf8 {
        path: String,
        /// 元の文字コード（選び直せる）
        encoding: &'static str,
        /// その文字コードで読んだ結果: (文字コード, 先頭の部分, 読めない文字があるか)
        preview: Option<(&'static str, String, bool)>,
    },
}

/// 組版結果を使い回せる条件: (文字サイズ, ダーク, Live Preview, カーソルの文字範囲, 画像の最大幅)
type LayoutKey = (f32, bool, bool, Option<(usize, usize)>, u32, u64);

struct Tab {
    path: String,
    text: String,
    /// 編集の元になったディスク上の内容。保存前にディスクと比べて、外部での変更を検知する
    base: String,
    /// 未保存の編集中に外部で書き換えられたときの、ディスク側の内容
    conflict: Option<String>,
    /// UTF-8 でないファイルの文字コード。あるあいだは読み取り専用（core が書き込みを断る）
    encoding: Option<&'static str>,
    dirty: bool,
    edited_at: Option<Instant>,
    version: u64,
    /// 次の描画でこの行（0始まり）へカーソルを移動する
    jump: Option<usize>,
    /// 次の描画でエディタにフォーカスを移す
    focus: bool,
    /// 次の描画でカーソルをこのバイト位置に置く
    place_cursor: Option<usize>,
    /// 次の描画でこの範囲（バイト位置）を選択し、見える位置までスクロールする（フォーカスは移さない）
    select: Option<std::ops::Range<usize>>,
    /// 最後に確認したカーソル位置（バイト）
    cursor: usize,
    /// ペインごとの組版（同じノートを出したペインの間で、幅やカーソルの違う組版を取り合わないように）
    layouts: HashMap<usize, PaneLayout>,
    preview: Option<(u64, u64, String)>,
    outline: Option<(u64, Vec<Heading>)>,
    /// 文字数・単語数（本文の版ごとに数え直す）
    counts: std::cell::Cell<Option<(u64, robsidian_core::text::Counts)>>,
    /// 保存した回数（プラグインのパネルを作り直す目安）
    saves: u64,
    /// 脚注の一覧（本文の版ごと）
    footnotes: Option<(u64, Vec<robsidian_core::text::Footnote>)>,
    /// プラグインが本文を書き換えた直後の版（その内容の保存では、保存のイベントを呼ばない）
    plugin_edit: Option<u64>,
    /// 折りたたんだ見出し
    folds: Folds,
}

/// 日 → その日のデイリーノートのパスと、カレンダーの印
type CalendarMarks = BTreeMap<chrono::NaiveDate, (String, sidebar::Mark)>;

/// `month`（1日）の月の、デイリーノートと、期日のあるタスク
fn calendar_marks(vault: &Vault, month: chrono::NaiveDate) -> CalendarMarks {
    let daily = vault.daily_paths();
    let mut out: CalendarMarks = month
        .iter_days()
        .take_while(|d| d.month() == month.month())
        .map(|day| {
            let path = daily(day);
            let note = vault.note(&path).is_some();
            (day, (path, sidebar::Mark { note, tasks: 0 }))
        })
        .collect();
    let tasks = vault.notes().flat_map(|n| &n.parsed.tasks);
    for due in tasks.filter(|t| !t.done()).filter_map(|t| t.due) {
        if let Some((_, mark)) = out.get_mut(&due) {
            mark.tasks += 1;
        }
    }
    out
}

/// 開き直すために覚えておく、閉じたタブ
struct ClosedTab {
    path: String,
    pane: usize,
    /// ペインの中の並び
    index: usize,
    cursor: usize,
}

impl Dialog {
    fn rename_heading(path: &str, heading: &parse::Heading) -> Self {
        Self::RenameHeading {
            path: path.to_string(),
            line: heading.line,
            old: heading.text.clone(),
            new: heading.text.clone(),
        }
    }
}

/// 1つのペインでの、エディタの組版
#[derive(Default)]
struct PaneLayout {
    key: Option<LayoutKey>,
    /// ブロックごとの組版（変わったブロックだけ組み直す）と、それを組んだときの設定
    /// （文字サイズ・テーマ・ライブ表示か・幅・テーマの版）
    blocks: editor::BlockCache,
    blocks_key: Option<(f32, bool, bool, u32, u64)>,
    /// 画像の読み込み待ちなどで、次の描画で組版をやり直す必要がある
    stale: bool,
}

impl Tab {
    /// すべてのペインの組版を、次の描画でやり直す
    fn relayout(&mut self) {
        self.layouts.values_mut().for_each(|l| l.stale = true);
    }

    fn new(path: String, text: String) -> Self {
        Self {
            path,
            base: text.clone(),
            text,
            conflict: None,
            encoding: None,
            dirty: false,
            edited_at: None,
            version: 0,
            jump: None,
            focus: false,
            place_cursor: None,
            select: None,
            cursor: 0,
            layouts: HashMap::new(),
            preview: None,
            outline: None,
            counts: std::cell::Cell::new(None),
            saves: 0,
            plugin_edit: None,
            folds: Folds::default(),
            footnotes: None,
        }
    }

    /// 読み取り専用のノートが書き換わっていたら、元の本文に戻す。戻したら true。
    /// 本文を変える所は多い（コマンド・プラグイン・チェックボックスなど）ので、漏れなくここで受け止める。
    /// 競合しているときは、読み取り専用になる前からの編集なので残す
    fn revert_read_only(&mut self) -> bool {
        if self.encoding.is_none() || !self.dirty || self.conflict.is_some() {
            return false;
        }
        self.set_text(self.base.clone());
        self.cursor = 0;
        self.dirty = false;
        self.edited_at = None;
        true
    }

    fn title(&self) -> &str {
        let name = file_name(&self.path);
        name.strip_suffix(".md").unwrap_or(name)
    }

    /// 入力の途中か（最後の編集から少ししか経っていない）。長いノートでは、文字数・脚注・アウトラインのような
    /// 本文全体から作る情報を入力のたびに作り直すと重いので、途中のあいだは前の結果を見せる
    fn typing(&self) -> bool {
        self.edited_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400))
    }

    fn counts(&self) -> robsidian_core::text::Counts {
        match self.counts.get() {
            Some((v, c)) if v == self.version || self.typing() => c,
            _ => {
                let c = robsidian_core::text::count(&self.text);
                self.counts.set(Some((self.version, c)));
                c
            }
        }
    }

    fn set_text(&mut self, text: String) {
        self.text = text;
        self.version += 1;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftTab {
    Files,
    Search,
    Tags,
    Tasks,
    Bookmarks,
}

enum PaletteItem {
    Note(String),
    Template(String),
    Create(String),
    Cmd(usize),
    /// ユーザーコマンド（`.robsidian/commands.toml`）
    User(usize),
    /// プラグインのコマンド（プラグインの番号, コマンドの番号）
    Plugin(usize, usize),
    /// ワークスペースの名前
    Layout(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaletteMode {
    Notes,
    Commands,
    /// 選んだテンプレートを現在のノートのカーソル位置に挿入する
    InsertTemplate,
    /// 選んだテンプレートで新規ノートを作る
    NewFromTemplate,
    /// 現在のノートを結合する先を選ぶ
    MergeTarget,
    /// 開くワークスペースを選ぶ
    Layouts,
    /// 削除するワークスペースを選ぶ
    DeleteLayout,
}

struct Palette {
    mode: PaletteMode,
    query: String,
    computed_for: Option<String>,
    items: Vec<PaletteItem>,
    selected: usize,
    /// スラッシュコマンドで開いた: (ノート, 入力した `/` のバイト位置)。コマンドを選んだら `/` を消す
    slash: Option<(String, usize)>,
}

/// ノート内の検索バー。
struct FindBar {
    query: find::Query,
    replace: String,
    show_replace: bool,
    /// 次の描画で検索欄にフォーカスする
    focus: bool,
    /// 次の描画で置換欄にフォーカスする
    focus_replace: bool,
    /// (ノートのパス, 本文の版, 検索条件) が変わったら一致を数え直す
    key: Option<(String, u64, find::Query)>,
    matches: Vec<std::ops::Range<usize>>,
    current: Option<usize>,
    error: Option<String>,
}

struct Completion {
    /// `[[` の直後のバイト位置（プラグインの補完では `trigger` の文字の位置）
    start: usize,
    query: String,
    items: Vec<CompletionItem>,
    selected: usize,
    /// プラグインの補完なら、そのプラグインの id（候補は返事が来てから入る）
    plugin: Option<String>,
}

struct CompletionItem {
    label: String,
    insert: String,
    /// 横に薄く見せる説明（リンクの補完ではノートのパス）
    detail: String,
    /// 選んだら `^id` を付けるブロック（ノートのパス, 最初の行, 文）。`insert` の後ろに新しい id を足す
    mark: Option<(String, usize, String)>,
}

/// `[[ノート#^` の補完の候補。`here` は、いま書いている行（そのブロックは出さない）
fn block_items(
    text: &str,
    path: &str,
    note: &str,
    want: &str,
    here: Option<usize>,
) -> Vec<CompletionItem> {
    block::blocks(text)
        .into_iter()
        .filter(|b| here.is_none_or(|l| !b.lines.contains(&l)))
        .filter(|b| {
            b.text.to_lowercase().contains(want)
                || b.id
                    .as_ref()
                    .is_some_and(|i| i.to_lowercase().contains(want))
        })
        .take(12)
        .map(|b| {
            let mut label: String = b.text.chars().take(48).collect();
            if label.len() < b.text.len() {
                label.push('…');
            }
            CompletionItem {
                label,
                insert: format!("{note}#^{}", b.id.as_deref().unwrap_or("")),
                detail: match &b.id {
                    Some(id) => format!("^{id}"),
                    None => "選ぶと、このブロックの終わりに目印（^id）を付けます".into(),
                },
                mark: b
                    .id
                    .is_none()
                    .then(|| (path.to_string(), b.lines.start, b.text.clone())),
            }
        })
        .collect()
}

/// 検索欄が空のときに見せるもの: 残した検索と、条件の書き方
fn saved_searches(
    ui: &mut egui::Ui,
    searches: &[workspace::SavedSearch],
    actions: &mut Vec<Action>,
) {
    if !searches.is_empty() {
        ui.add_space(4.0);
        ui.weak("残した検索");
        for (i, s) in searches.iter().enumerate() {
            let row = ui.selectable_label(false, &s.name).on_hover_text(&s.query);
            if row.clicked() {
                actions.push(Action::Search(s.query.clone()));
            }
            row.context_menu(|ui| {
                if ui.button("条件や名前を変えて残す…").clicked() {
                    actions.push(Action::Dialog(Dialog::SaveSearch {
                        name: s.name.clone(),
                        query: s.query.clone(),
                    }));
                }
                if ui.button("消す").clicked() {
                    actions.push(Action::RemoveSearch(i));
                }
            });
        }
    }
    ui.add_space(8.0);
    ui.weak("書き方（押すと欄に入ります）");
    for (example, about) in [
        ("りんご みかん", "どちらも含む"),
        ("りんご OR みかん", "どちらかを含む"),
        ("りんご -みかん", "みかんを含まない"),
        ("\"赤い りんご\"", "この並びのまま"),
        (
            "line:(赤 りんご)",
            "同じ行にある（section: は同じ見出しの下）",
        ),
        ("file:会議 tag:仕事", "名前とタグで絞る"),
        ("/\\d{4}-\\d{2}/", "正規表現"),
        ("task:todo due:week", "タスクを探す"),
    ] {
        let row = ui
            .add(egui::Button::new(RichText::new(example).small()).frame(false))
            .on_hover_text(about);
        if row.clicked() {
            actions.push(Action::Search(example.to_string()));
        }
        ui.add(egui::Label::new(RichText::new(format!("　{about}")).small().weak()).wrap());
    }
}

/// 補完の候補に出したブロックを、いまの本文から探す（行がずれていたら、同じ文のもの）
fn find_block(text: &str, line: usize, label: &str) -> Option<block::Block> {
    let mut same: Vec<_> = block::blocks(text)
        .into_iter()
        .filter(|b| b.text == label && b.id.is_none())
        .collect();
    let i = (0..same.len()).min_by_key(|&i| same[i].lines.start.abs_diff(line))?;
    Some(same.swap_remove(i))
}

pub struct App {
    cfg: Config,
    vault: Option<Vault>,
    /// 索引が変わるたびに増える（キャッシュの無効化用）
    generation: u64,
    tabs: Vec<Tab>,
    active: usize,
    left_tab: LeftTab,
    search_query: String,
    search_hits: Vec<NoteHit>,
    search_key: Option<(String, u64)>,
    /// 検索の条件の書き間違い
    search_errors: Vec<String>,
    focus_search: bool,
    files: tree::FileList,
    /// カレンダーで見ている月（1日）と、その月の印（日 → デイリーノートのパスと印）
    calendar_month: chrono::NaiveDate,
    calendar_marks: Option<((u64, chrono::NaiveDate), CalendarMarks)>,
    tag_tree: Option<(u64, Vec<sidebar::TagNode>)>,
    /// 使っていない添付ファイルの一覧
    unused: Option<UnusedView>,
    replace_all: Option<ReplaceView>,
    updates: crate::updates::Updates,
    /// もう一度起動したときの頼みを受ける
    server: Option<crate::instance::Server>,
    /// クリップボードの HTML を読む（テストで差し替える）
    read_html: fn() -> Option<String>,
    /// 0 でなければ、届いた貼り付けは文字だけにする（あと何フレームか）
    plain_paste: u8,
    /// コマンドのキー（`cfg.shortcuts` を反映したもの）
    keys: crate::shortcuts::Keys,
    /// 閉じたタブ（新しいものが後ろ）
    closed: Vec<ClosedTab>,
    /// OS から落とされて、まだ行き先の決まっていないファイル
    dropped: Option<(Vec<PathBuf>, Instant)>,
    /// このフレームで行き先を決めるファイル
    landing: Vec<PathBuf>,
    palette: Option<Palette>,
    completion: Option<Completion>,
    completion_dismissed: Option<usize>,
    dialog: Option<Dialog>,
    history: Option<HistoryView>,
    find: Option<FindBar>,
    /// 検索バーを閉じた後も `n` で続きを探せるよう、最後の検索条件を覚えておく
    last_find: Option<find::Query>,
    vim: Vim,
    task_filter: String,
    task_show_done: bool,
    /// タスク一覧: ((索引の世代, 条件, 今日), 結果)
    task_cache: Option<((u64, String, chrono::NaiveDate), Vec<search::TaskHit>)>,
    settings: Option<SettingsView>,
    /// 読み込んだ日本語フォントのパス
    font_in_use: Option<String>,
    /// 順序を保つために次のフレームへ回した入力イベント
    deferred_events: Vec<egui::Event>,
    /// IMEで変換中か（変換中のEnterやTabは編集補助の対象にしない）
    ime_composing: bool,
    workspace: Workspace,
    /// 戻る/進むの履歴: (ノートのパス, カーソルのあった行)
    nav_back: Vec<(String, usize)>,
    nav_forward: Vec<(String, usize)>,
    /// 戻る/進むで移動中（このときは履歴に積まない）
    navigating: bool,
    file_dialog: egui_file_dialog::FileDialog,
    md_cache: CommonMarkCache,
    /// ホバープレビュー用（本文のプレビューとはスクロールなどの状態を分ける）
    hover_cache: CommonMarkCache,
    /// エディタ内に埋め込んだノートの描画用
    embed_cache: CommonMarkCache,
    /// 埋め込んだノートを描いた高さ（次の組版で場所を確保するために覚えておく）
    embed_heights: HashMap<String, f32>,
    /// ライブ表示のクエリブロック: 結果を描いた高さ（クエリ@幅 → 高さ）と、結果のMarkdown（クエリ → (索引の世代, 日付, Markdown)）
    query_heights: HashMap<String, f32>,
    query_results: HashMap<String, (u64, chrono::NaiveDate, String)>,
    /// 未リンクの言及: (索引の世代, ノートのパス, 結果)
    mentions: Option<(u64, String, Vec<Mention>)>,
    graph: Graph,
    show_graph: bool,
    watcher: Option<(notify::RecommendedWatcher, mpsc::Receiver<Vec<PathBuf>>)>,
    rescan_at: Option<Instant>,
    toast: Option<(String, Instant)>,
    /// 最後に当てたスタイル: (ダーク, 文字サイズ, テーマの世代)
    applied_style: Option<(bool, f32, u64)>,
    /// 最後に設定ファイルへ書いたタブ構成（変化したら書き直す）
    saved_session: (Vec<String>, usize, crate::panes::Panes),
    props_panel: PropsPanel,
    /// ペインの分割と、ペインごとのタブ
    panes: crate::panes::Panes,
    /// このフレームでクリックされた、フォーカスの無いペイン
    pane_clicked: Option<usize>,
    user_cmds: external::UserCommands,
    jobs: Vec<external::Job>,
    /// 実行の許可を待っているユーザーコマンド
    /// (実行を頼まれたコマンド, 許可を求めている設定ファイルの本文)
    trust_prompt: Option<(external::Request, String)>,
    /// プラグイン（フェーズE1）
    plugins: crate::plugins::Plugins,
    /// プラグインの許可を求めている（プラグインの id, 許可したら実行するコマンド）
    plugin_trust: Option<(String, Option<(usize, usize)>)>,
    /// これから呼ぶプラグインのイベント（ノート, 種類）
    plugin_events: Vec<(String, robsidian_core::plugin::EventKind)>,
    /// プラグインのパネルを描く Markdown のキャッシュ
    plugin_md: CommonMarkCache,

    git: external::GitState,
    /// コミットメッセージの入力中
    commit_message: Option<String>,
    theme: crate::theme::ThemeFile,
    mermaid: crate::mermaid::Mermaid,
    /// 開いている `.base` の表
    base_view: Option<crate::base_view::BaseView>,
    /// 開いている `.canvas`
    canvas_view: Option<crate::canvas_view::CanvasView>,
    /// 録音中
    recorder: Option<crate::recorder::Recorder>,
    /// 再生中の音声
    player: Option<crate::player::Player>,
    /// スライド表示中: (ノート, 何枚目)
    slideshow: Option<(String, usize)>,
    /// 折りたためるコールアウトを開いた / 閉じた: (ノート, 最初の行) → 開いているか
    callout_folds: HashMap<(String, usize), bool>,
    /// 関連ノート: (索引の世代, ノートのパス, 計算した時刻, 結果)
    related: Option<(u64, String, Instant, Vec<robsidian_core::related::Related>)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        let ctx = &cc.egui_ctx;
        let mut app = Self::with_config(ctx, start.cfg, start.vault);
        let wake = ctx.clone();
        // 受け取れなくても、アプリは使える（もう一度起動したときに、新しい窓が開くだけ）
        app.server = crate::config::run_dir()
            .and_then(|d| crate::instance::Server::start(&d, move || wake.request_repaint()).ok());
        if let (Some(server), Some(vault)) = (&app.server, &app.vault) {
            server.set_vault(vault.root());
        }
        if let Some(url) = start.url {
            app.open_link(&url, ctx);
        }
        app
    }

    fn with_config(ctx: &egui::Context, cfg: Config, vault_arg: Option<PathBuf>) -> Self {
        let keys = crate::shortcuts::Keys::new(&cfg.shortcuts);
        preview::set_features(&cfg.features);
        let font = fonts::install(
            ctx,
            (!cfg.font_path.is_empty()).then(|| std::path::Path::new(&cfg.font_path)),
        );
        let mut app = Self {
            cfg,
            vault: None,
            generation: 0,
            tabs: Vec::new(),
            active: 0,
            left_tab: LeftTab::Files,
            search_query: String::new(),
            search_hits: Vec::new(),
            search_key: None,
            search_errors: Vec::new(),
            focus_search: false,
            files: tree::FileList::default(),
            calendar_month: chrono::Local::now()
                .date_naive()
                .with_day(1)
                .unwrap_or_default(),
            calendar_marks: None,
            tag_tree: None,
            unused: None,
            replace_all: None,
            updates: Default::default(),
            server: None,
            read_html: if cfg!(test) { || None } else { clipboard_html },
            plain_paste: 0,
            keys,
            closed: Vec::new(),
            dropped: None,
            landing: Vec::new(),
            palette: None,
            completion: None,
            completion_dismissed: None,
            dialog: None,
            history: None,
            find: None,
            last_find: None,
            vim: Vim::default(),
            task_filter: String::new(),
            task_show_done: false,
            task_cache: None,
            settings: None,
            font_in_use: font.map(|p| p.display().to_string()),
            deferred_events: Vec::new(),
            ime_composing: false,
            workspace: Workspace::default(),
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            navigating: false,
            file_dialog: egui_file_dialog::FileDialog::new().title("vaultフォルダを選択"),
            md_cache: CommonMarkCache::default(),
            hover_cache: CommonMarkCache::default(),
            embed_cache: CommonMarkCache::default(),
            embed_heights: HashMap::new(),
            query_heights: HashMap::new(),
            query_results: HashMap::new(),
            mentions: None,
            graph: Graph::new(true),
            show_graph: false,
            watcher: None,
            rescan_at: None,
            toast: None,
            applied_style: None,
            saved_session: (Vec::new(), 0, crate::panes::Panes::default()),
            props_panel: PropsPanel::default(),
            panes: crate::panes::Panes::default(),
            pane_clicked: None,
            user_cmds: Default::default(),
            jobs: Vec::new(),
            trust_prompt: None,
            plugins: Default::default(),
            plugin_trust: None,
            plugin_events: Vec::new(),
            plugin_md: CommonMarkCache::default(),

            git: Default::default(),
            commit_message: None,
            theme: Default::default(),
            related: None,
            mermaid: Default::default(),
            callout_folds: HashMap::new(),
            base_view: None,
            canvas_view: None,
            recorder: None,
            player: None,
            slideshow: None,
        };
        // 前回と同じvaultを開くときは、前回のタブを復元する（引数で指定した場合も）
        let same = |p: &PathBuf| {
            let last = app.cfg.vault.as_ref().and_then(|v| v.canonicalize().ok());
            last.is_some() && p.canonicalize().ok() == last
        };
        let restore = vault_arg.as_ref().is_none_or(same);
        if let Some(path) = vault_arg.or_else(|| app.cfg.vault.clone()) {
            let (tabs, active) = (std::mem::take(&mut app.cfg.open_tabs), app.cfg.active_tab);
            app.open_vault(path, ctx);
            if restore {
                for path in tabs {
                    app.open_note(&path, None);
                }
                app.active = active.min(app.tabs.len().saturating_sub(1));
                // 分割の状態を戻す（前の版の設定なら、もう一方のペインのノートから作る）
                let paths: Vec<String> = app.tabs.iter().map(|t| t.path.clone()).collect();
                app.panes = app.cfg.panes.clone().unwrap_or_else(|| {
                    crate::panes::Panes::from_legacy(
                        &paths,
                        app.cfg.split.as_deref(),
                        app.cfg.split_focus_right,
                    )
                });
                app.sync_panes();
            }
        }
        app
    }

    /// 開いているタブを設定ファイルに記録する（異常終了しても次回復元できるように）。
    fn persist_session(&mut self) {
        let session = (
            self.tabs.iter().map(|t| t.path.clone()).collect(),
            self.active,
            self.panes.clone(),
        );
        if session != self.saved_session {
            self.cfg.open_tabs.clone_from(&session.0);
            self.cfg.active_tab = session.1;
            self.cfg.panes = Some(session.2.clone());
            self.cfg.split = None;
            self.cfg.save();
            self.saved_session = session;
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn current(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    // ---- vault ----

    fn open_vault(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.save_all();
        match Vault::open(&path) {
            Ok(vault) => {
                self.cfg.remember_vault(vault.root().to_path_buf());
                if let Some(server) = &self.server {
                    server.set_vault(vault.root());
                }
                self.tabs.clear();
                self.active = 0;
                self.watcher = None;
                self.start_watcher(&vault, ctx);
                self.workspace = Workspace::load(vault.root());
                let mut vault = vault;
                vault.history_limits = self.cfg.history_limits();
                self.nav_back.clear();
                self.nav_forward.clear();
                self.user_cmds = Default::default();
                self.jobs.clear();
                self.trust_prompt = None;
                self.plugins = Default::default();
                self.plugin_trust = None;
                self.plugin_events.clear();
                self.git = external::GitState::detect(vault.root());
                self.commit_message = None;
                self.theme.reset();
                self.related = None;
                self.vault = Some(vault);
                self.generation += 1;
                self.cfg.save();
            }
            Err(e) => {
                self.cfg.vault = None;
                self.toast(format!("vaultを開けません: {e:#}"));
            }
        }
    }

    fn start_watcher(&mut self, vault: &Vault, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let handler = move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                if !matches!(event.kind, notify::EventKind::Access(_))
                    && tx.send(event.paths).is_ok()
                {
                    ctx.request_repaint();
                }
            }
        };
        let watcher = notify::recommended_watcher(handler).and_then(|mut w| {
            w.watch(vault.root(), notify::RecursiveMode::Recursive)?;
            Ok(w)
        });
        match watcher {
            Ok(w) => self.watcher = Some((w, rx)),
            Err(e) => self.toast(format!("ファイル監視を開始できません: {e}")),
        }
    }

    /// 外部での変更（別エディタ、git pull、Obsidian本体など）を索引に取り込む。
    fn poll_watcher(&mut self, ctx: &egui::Context) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut changed = false;
        if let Some((_, rx)) = &self.watcher {
            for paths in rx.try_iter() {
                for abs in paths {
                    let Some(rel) = vault.rel(&abs) else {
                        // 設定ファイル（.robsidian/commands.toml や theme.toml）は待たずに読み直す
                        if abs.starts_with(vault.root().join(".robsidian")) {
                            self.user_cmds.recheck();
                            self.theme.recheck();
                        }
                        continue;
                    };
                    self.git.mark_stale();
                    if is_note_path(&rel) {
                        changed |= vault.reload(&rel);
                    } else {
                        self.rescan_at = Some(Instant::now() + RESCAN_DELAY);
                    }
                }
            }
        }
        if let Some(at) = self.rescan_at {
            if Instant::now() >= at {
                vault.rescan();
                self.rescan_at = None;
                changed = true;
            } else {
                ctx.request_repaint_after(RESCAN_DELAY);
            }
        }
        if changed {
            self.generation += 1;
            self.sync_tabs();
        }
    }

    /// 未編集のタブを索引の内容に合わせる。消えたノートのタブは閉じる。
    fn sync_tabs(&mut self) {
        let Some(vault) = &self.vault else { return };
        let before = self.tabs.len();
        self.tabs.retain_mut(|tab| match vault.note(&tab.path) {
            Some(note) => {
                tab.encoding = note.encoding;
                if tab.dirty && note.encoding.is_some() {
                    // 編集中に、外部で UTF-8 でないファイルになった。編集は残して選んでもらう
                    tab.conflict = Some(note.text.clone());
                } else if note.text == tab.text {
                    // 外部で同じ内容になった（または自分の保存が反映された）
                    tab.base.clone_from(&note.text);
                    tab.conflict = None;
                } else if !tab.dirty {
                    tab.set_text(note.text.clone());
                    tab.base.clone_from(&note.text);
                } else if note.text != tab.base {
                    // 未保存の編集中に外部で書き換えられた。黙って上書きしない
                    tab.conflict = Some(note.text.clone());
                }
                true
            }
            None => tab.dirty,
        });
        if self.tabs.len() != before {
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
    }

    fn save_tab(&mut self, idx: usize) {
        let (Some(vault), Some(tab)) = (self.vault.as_mut(), self.tabs.get_mut(idx)) else {
            return;
        };
        if !tab.dirty {
            return;
        }
        if tab.revert_read_only() {
            self.toast(READ_ONLY);
            return;
        }
        if tab.conflict.is_some() {
            // 解決前にタブを閉じたり終了したりしても編集が消えないよう、履歴に退避しておく
            let _ = robsidian_core::history::snapshot_with(
                vault.root(),
                &tab.path,
                &tab.text,
                vault.history_limits,
            );
            return;
        }
        // 索引の更新（ファイル監視）を待たず、実ファイルで外部の変更を確かめる
        if let Some(disk) = vault.disk_text(&tab.path) {
            if disk != tab.base && disk != tab.text {
                tab.conflict = Some(disk);
                tab.edited_at = None;
                return;
            }
        }
        match vault.write_note(&tab.path, &tab.text) {
            Ok(()) => {
                tab.dirty = false;
                tab.edited_at = None;
                tab.base.clone_from(&tab.text);
                tab.saves += 1;
                // プラグインが書き換えた内容の保存では、保存のイベントをもう一度は呼ばない（無限に続かないように）
                if tab.plugin_edit != Some(tab.version) {
                    self.plugin_events
                        .push((tab.path.clone(), robsidian_core::plugin::EventKind::Save));
                }
                self.generation += 1;
                self.git.mark_stale();
            }
            Err(e) => {
                // 失敗し続けて毎フレーム再試行しないよう、次の編集まで自動保存を止める
                tab.edited_at = None;
                self.toast(format!("保存に失敗しました: {e:#}"));
            }
        }
    }

    fn save_all(&mut self) {
        for i in 0..self.tabs.len() {
            self.save_tab(i);
        }
    }

    fn autosave(&mut self, ctx: &egui::Context) {
        // 読み取り専用のノートは、保存を待たずにすぐ戻す
        let mut reverted = false;
        for tab in &mut self.tabs {
            reverted |= tab.revert_read_only();
        }
        if reverted {
            self.toast(READ_ONLY);
        }
        for i in 0..self.tabs.len() {
            if let Some(at) = self.tabs[i].edited_at {
                let delay = Duration::from_secs_f32(self.cfg.autosave_secs.clamp(0.3, 60.0));
                if at.elapsed() >= delay {
                    self.save_tab(i);
                } else {
                    ctx.request_repaint_after(delay);
                }
            }
        }
    }

    fn open_note(&mut self, path: &str, line: Option<usize>) {
        // ほかのペインに出ているノートなら、そのペインに移る（`active` の移動でフォーカスも移る）
        if self.vault.as_ref().is_some_and(|v| v.note(path).is_some()) {
            self.record_navigation(path);
            self.workspace.touch(path);
            self.save_workspace();
        }
        let idx = match self.tabs.iter().position(|t| t.path == path) {
            Some(i) => i,
            None => {
                let Some(note) = self.vault.as_ref().and_then(|v| v.note(path)) else {
                    self.toast(format!("ノートが見つかりません: {path}"));
                    return;
                };
                let mut tab = Tab::new(path.to_string(), note.text.clone());
                tab.encoding = note.encoding;
                self.tabs.push(tab);
                self.tabs.len() - 1
            }
        };
        self.active = idx;
        self.tabs[idx].jump = line.or(self.tabs[idx].jump);
        self.tabs[idx].focus = true;
        self.show_graph = false;
        self.completion = None;
        self.plugin_events
            .push((path.to_string(), robsidian_core::plugin::EventKind::Open));
    }

    /// 別のノートへ移る前に、いまの場所を「戻る」の履歴に積む。
    fn record_navigation(&mut self, to: &str) {
        if self.navigating || self.show_graph {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.path == to {
            return;
        }
        let line = tab.text[..tab.cursor.min(tab.text.len())]
            .matches('\n')
            .count();
        self.nav_back.push((tab.path.clone(), line));
        if self.nav_back.len() > 100 {
            self.nav_back.remove(0);
        }
        self.nav_forward.clear();
    }

    fn navigate(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.nav_back, &mut self.nav_forward)
        } else {
            (&mut self.nav_forward, &mut self.nav_back)
        };
        let Some(vault) = &self.vault else {
            return;
        };
        // 消えたノートは飛ばす
        let target = loop {
            match from.pop() {
                Some((path, line)) if vault.note(&path).is_some() => break Some((path, line)),
                Some(_) => continue,
                None => break None,
            }
        };
        let Some((path, line)) = target else {
            return;
        };
        if let Some(tab) = self.tabs.get(self.active) {
            let here = tab.text[..tab.cursor.min(tab.text.len())]
                .matches('\n')
                .count();
            to.push((tab.path.clone(), here));
        }
        self.navigating = true;
        self.open_note(&path, Some(line));
        self.navigating = false;
    }

    fn save_workspace(&self) {
        if let Some(vault) = &self.vault {
            self.workspace.save(vault.root());
        }
    }

    /// 現在のノートのカーソル位置に文字列を挿入する。
    /// 編集中のノートを書き換え、カーソルを置く（Ctrl+Z で戻せる）
    fn apply_edit(&mut self, ctx: &egui::Context, edit: &edit::Edit) {
        let Some(path) = self.current().map(|t| t.path.clone()) else {
            return;
        };
        if self.refuse_read_only(&path) {
            return;
        }
        let tab = &mut self.tabs[self.active];
        if tab.text[edit.range.clone()] != edit.insert {
            let mut text = tab.text.clone();
            edit.apply(&mut text);
            replace_text_undoable(ctx, tab, text, edit.select.clone());
        }
        // `select` は画面の中央まで送ってしまうので、カーソルだけを置く
        tab.select = None;
        tab.place_cursor = Some(edit.select.end);
        tab.focus = true;
    }

    fn insert_at_cursor(&mut self, text: &str) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let at = tab.cursor.min(tab.text.len());
        let mut body = tab.text.clone();
        body.insert_str(at, text);
        tab.set_text(body);
        tab.place_cursor = Some(at + text.len());
        tab.focus = true;
        tab.dirty = true;
        tab.edited_at = Some(Instant::now());
    }

    fn follow_link(&mut self, target: &str, from: &str, ctx: &egui::Context) {
        if editor::is_url(target) {
            return self.open_url(target, ctx);
        }
        let (target, heading) = match target.split_once('#') {
            Some((t, h)) => (t.trim(), Some(h)),
            None => (target.trim(), None),
        };
        let Some(vault) = &self.vault else { return };
        // `[[#見出し]]` は同じノート内のリンク
        let same_note = target.is_empty().then(|| from.to_string());
        if let Some(path) = same_note.or_else(|| vault.resolve(target, from).map(str::to_string)) {
            self.open_note(&path, None);
            if let Some(heading) = heading {
                self.jump_to_heading(&path, heading);
            }
        } else if let Some(file) = vault.resolve_file(target, from).map(str::to_string) {
            if self.cfg.features.audio && crate::player::is_audio(&file) {
                // 録音などの音声は、その場で鳴らす（もう一度で止める）
                self.toggle_audio(&file);
            } else {
                self.open_external(&file);
            }
        } else if !target.is_empty() {
            // Obsidianと同じく、存在しないリンクを開くとノートを作る
            self.create_and_open(target);
        }
    }

    /// 音声を鳴らす。同じファイルを鳴らしていれば止める。
    fn toggle_audio(&mut self, path: &str) {
        let same = self.player.as_ref().is_some_and(|p| p.path == path);
        self.player = None;
        if same {
            return;
        }
        let Some(vault) = &self.vault else { return };
        self.player = Some(crate::player::Player::start(
            vault.abs(path),
            path.to_string(),
        ));
    }

    /// 開いているノートの、見出しか `^id` のブロックへ移動する。`a#b` のような入れ子の指定は最後の見出しで探す。
    fn jump_to_heading(&mut self, path: &str, heading: &str) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) else {
            return;
        };
        match block::section(&tab.text, heading) {
            Some(lines) => tab.jump = Some(lines.start),
            None if heading.trim().is_empty() => {}
            None if heading.trim_start().starts_with('^') => {
                self.toast(format!("ブロックが見つかりません: {heading}"));
            }
            None => self.toast(format!("見出しが見つかりません: {heading}")),
        }
    }

    /// ファイルを既定のアプリで開く
    fn open_external(&mut self, rel: &str) {
        use crate::open::{file, Opened};
        let Some(vault) = &self.vault else { return };
        match file(&vault.abs(rel)) {
            Opened::Yes => {}
            Opened::Revealed => self.toast(format!(
                "プログラムとして動くファイルなので、開かずに場所を見せました: {rel}"
            )),
            Opened::No => self.toast(format!("開けません: {rel}")),
        }
    }

    /// URL を既定のブラウザで開く
    fn open_url(&mut self, url: &str, ctx: &egui::Context) {
        if uri::is_link(url) {
            return self.open_link(url, ctx);
        }
        if !crate::open::url(url) {
            self.toast(format!("開けない URL です: {url}"));
        }
    }

    // ---- コマンド ----

    fn run(&mut self, cmd: Command, ctx: &egui::Context) {
        // オフにした機能は動かさない（録音中にオフにしたときは、止めることだけはできる）
        if !cmd.enabled(&self.cfg.features) && !(cmd == Command::Record && self.recorder.is_some())
        {
            self.toast("この機能は設定（コアプラグイン）でオフになっています");
            return;
        }
        let current = self.current().map(|t| t.path.clone());
        match cmd {
            Command::QuickSwitch | Command::Palette => {
                let mode = if cmd == Command::Palette {
                    PaletteMode::Commands
                } else {
                    PaletteMode::Notes
                };
                self.palette = Some(Palette {
                    mode,
                    query: String::new(),
                    computed_for: None,
                    items: Vec::new(),
                    selected: 0,
                    slash: None,
                });
            }
            Command::SearchAll => {
                self.cfg.show_left = true;
                self.left_tab = LeftTab::Search;
                self.focus_search = true;
            }
            Command::NewNote => {
                let dir = current.as_deref().map(parent_dir).unwrap_or("").to_string();
                self.dialog = Some(Dialog::NewNote {
                    dir,
                    name: String::new(),
                    template: None,
                });
            }
            Command::Daily => self.open_daily(chrono::Local::now().date_naive()),
            Command::Save => self.save_all(),
            Command::CloseTab => self.close_in(self.panes.focused, self.active),
            Command::CloseOthers => {
                if let Some(path) = current {
                    self.close_others(self.panes.focused, &path);
                }
            }
            Command::ReopenTab => self.reopen_tab(),
            Command::Print => {
                self.save_all();
                let (Some(path), Some(vault)) = (current, self.vault.as_ref()) else {
                    self.toast("ノートを開いてから使ってください");
                    return;
                };
                match vault.write_print(&path) {
                    Ok(file) => {
                        let msg = match crate::open::file(&file) {
                            crate::open::Opened::Yes => {
                                "ブラウザで開きました。ブラウザの印刷（Ctrl+P）から、PDF にもできます"
                                    .to_string()
                            }
                            _ => format!("ブラウザを開けません。書き出した HTML: {}", file.display()),
                        };
                        self.toast(msg);
                    }
                    Err(e) => self.toast(format!("書き出せません: {e:#}")),
                }
            }
            Command::UnusedFiles => {
                self.save_all();
                if let Some(vault) = self.vault.as_mut() {
                    // 外部で足された埋め込みを見落とさないように、読み直してから探す
                    vault.rescan();
                    self.generation += 1;
                    let files = robsidian_core::unused::find(vault);
                    self.unused = Some(UnusedView::new(files));
                }
                self.sync_tabs();
            }
            Command::TogglePin => {
                if let Some(path) = current {
                    self.panes.toggle_pin(&path);
                }
            }
            Command::RenameHeading => {
                let Some(tab) = self.current() else { return };
                let at = tab.cursor.min(tab.text.len());
                let line = tab.text[..at].matches('\n').count();
                // カーソルのある節の見出し
                let headings = parse::parse(&tab.text).headings;
                match headings.into_iter().rfind(|h| h.line <= line) {
                    Some(h) => self.dialog = Some(Dialog::rename_heading(&tab.path, &h)),
                    None => self.toast("カーソルの位置より上に見出しがありません"),
                }
            }
            Command::NextTab | Command::PrevTab => {
                // 同じペインのタブを順に
                let next = self.current().and_then(|t| {
                    self.panes
                        .cycle(self.panes.focused, &t.path, cmd == Command::NextTab)
                });
                if let Some(i) = next.and_then(|p| self.tabs.iter().position(|t| t.path == p)) {
                    self.active = i;
                    self.show_graph = false;
                }
            }
            Command::ToggleView => self.cfg.view_mode = self.cfg.view_mode.next(),
            Command::ToggleGraph => self.show_graph = !self.show_graph,
            Command::ToggleLeft => self.cfg.show_left = !self.cfg.show_left,
            Command::ToggleRight => self.cfg.show_right = !self.cfg.show_right,
            Command::FollowLink => {
                if let Some(tab) = self.current() {
                    if let Some(target) =
                        editor::follow_at(&tab.text, tab.cursor.min(tab.text.len()))
                    {
                        let from = tab.path.clone();
                        self.follow_link(&target, &from, ctx);
                    }
                }
            }
            Command::Rename => {
                if let Some(path) = current {
                    self.dialog = Some(Dialog::Rename {
                        new: path.clone(),
                        path,
                    });
                }
            }
            Command::Delete => {
                if let Some(path) = current {
                    self.dialog = Some(Dialog::Delete { paths: vec![path] });
                }
            }
            Command::History => {
                if let Some(path) = current {
                    self.open_history(&path);
                }
            }
            Command::ReplaceAll => {
                let text = self.selected_line(ctx).unwrap_or_default();
                self.open_replace_all(text);
            }
            Command::Find | Command::Replace => {
                if self.cfg.view_mode == ViewMode::Preview {
                    self.cfg.view_mode = ViewMode::Live;
                }
                let selected = self.selected_line(ctx);
                let bar = self.find.get_or_insert_with(|| FindBar {
                    query: find::Query::default(),
                    replace: String::new(),
                    show_replace: false,
                    focus: true,
                    focus_replace: false,
                    key: None,
                    matches: Vec::new(),
                    current: None,
                    error: None,
                });
                if let Some(t) = selected {
                    bar.query.text = t;
                }
                // 置換で開いたときは、検索語が入っていれば置換欄から打てるようにする
                let to_replace = cmd == Command::Replace && !bar.query.text.is_empty();
                bar.focus = !to_replace;
                bar.focus_replace = to_replace;
                bar.show_replace |= cmd == Command::Replace;
            }
            Command::FindNext | Command::FindPrev => self.find_step(cmd == Command::FindNext),
            Command::PastePlain => {
                // 頼んだ貼り付けは、このあとのフレームで届く
                self.plain_paste = 3;
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            Command::CopyUrl => {
                if let (Some(vault), Some(note)) = (&self.vault, current) {
                    ctx.copy_text(uri::to_note(&vault_name(vault.root()), &note));
                    self.toast("リンクをコピーしました");
                }
            }
            Command::Settings => self.settings = Some(SettingsView::new(&self.cfg)),
            Command::ToggleSplit => self.split_pane(crate::panes::Dir::Row),
            Command::SplitDown => self.split_pane(crate::panes::Dir::Column),
            Command::ClosePane => {
                let id = self.panes.focused;
                self.close_pane(id);
            }
            Command::SwapPane => {
                if let Some(id) = self.panes.next_pane() {
                    self.focus_pane(id);
                }
            }
            Command::AddProperty => {
                if current.is_some() {
                    self.cfg.view_mode = ViewMode::Live;
                    self.props_panel.start_adding();
                }
            }
            Command::ToggleVim => {
                self.cfg.vim = !self.cfg.vim;
                self.vim = Vim::default();
                self.cfg.save();
                self.toast(if self.cfg.vim {
                    "Vimキーバインドを有効にしました（Escでノーマルモード）"
                } else {
                    "Vimキーバインドを無効にしました"
                });
            }
            Command::GoBack => self.navigate(true),
            Command::GoForward => self.navigate(false),
            Command::ToggleBookmark => {
                if let Some(path) = current {
                    self.toggle_bookmark(&path);
                }
            }
            Command::InsertTemplate | Command::NewFromTemplate => {
                let Some(vault) = &self.vault else { return };
                if vault.templates().is_empty() {
                    let folder = vault.template_folder();
                    self.toast(format!(
                        "テンプレートがありません。「{folder}」フォルダにノートを置いてください"
                    ));
                    return;
                }
                if cmd == Command::InsertTemplate && current.is_none() {
                    self.toast("テンプレートを挿入するノートを開いてください");
                    return;
                }
                let mode = if cmd == Command::InsertTemplate {
                    PaletteMode::InsertTemplate
                } else {
                    PaletteMode::NewFromTemplate
                };
                self.palette = Some(Palette {
                    mode,
                    query: String::new(),
                    computed_for: None,
                    items: Vec::new(),
                    selected: 0,
                    slash: None,
                });
            }
            Command::OpenVault => self.file_dialog.pick_directory(),
            Command::ToggleTheme => self.cfg.dark = !self.cfg.dark,
            Command::Rescan => {
                if let Some(vault) = self.vault.as_mut() {
                    vault.rescan();
                    self.generation += 1;
                    self.sync_tabs();
                }
                self.user_cmds.recheck();
                self.git.mark_stale();
                self.mermaid.forget_failures();
                for tab in &mut self.tabs {
                    tab.preview = None;
                }
            }
            Command::RandomNote => {
                let Some(vault) = &self.vault else { return };
                let paths: Vec<&str> = vault
                    .notes()
                    .map(|n| n.path.as_str())
                    .filter(|p| Some(*p) != current.as_deref())
                    .collect();
                if paths.is_empty() {
                    self.toast("ほかのノートがありません");
                    return;
                }
                // 乱数の代わりに時刻のナノ秒を使う（毎回違うノートが出れば十分）
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos() as usize ^ d.as_secs() as usize);
                let path = paths[nanos % paths.len()].to_string();
                self.open_note(&path, None);
            }
            Command::UniqueNote => {
                // Obsidian と同じく「年月日時分」の名前で作る。同じ名前があれば秒を足す
                let Some(vault) = &self.vault else { return };
                let dir = current.as_deref().map(parent_dir).unwrap_or("").to_string();
                let now = chrono::Local::now();
                let join = |name: String| {
                    if dir.is_empty() {
                        name
                    } else {
                        format!("{dir}/{name}")
                    }
                };
                let mut name = join(now.format("%Y%m%d%H%M").to_string());
                if vault.note(&format!("{name}.md")).is_some() {
                    name = join(now.format("%Y%m%d%H%M%S").to_string());
                    let mut n = 2;
                    while vault.note(&format!("{name}.md")).is_some() {
                        name = join(format!("{}-{n}", now.format("%Y%m%d%H%M%S")));
                        n += 1;
                    }
                }
                self.create_and_open(&name);
            }
            Command::ExtractNote => self.start_extract(ctx),
            Command::Record => match self.recorder.take() {
                Some(rec) => self.finish_recording(rec),
                None => match current {
                    Some(path) => match crate::recorder::Recorder::start(path) {
                        Ok(rec) => self.recorder = Some(rec),
                        Err(e) => self.toast(format!("{e:#}")),
                    },
                    None => self.toast("録音を埋め込むノートを開いてください"),
                },
            },
            Command::Slides => match current {
                Some(path) => {
                    self.save_all();
                    self.slideshow = Some((path, 0));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                }
                None => self.toast("スライドにするノートを開いてください"),
            },
            Command::MergeNote | Command::OpenLayout | Command::DeleteLayout => {
                let mode = match cmd {
                    Command::MergeNote if current.is_none() => {
                        self.toast("結合するノートを開いてください");
                        return;
                    }
                    Command::MergeNote => PaletteMode::MergeTarget,
                    _ if self.workspace.layouts.is_empty() => {
                        self.toast("保存したワークスペースはありません");
                        return;
                    }
                    Command::OpenLayout => PaletteMode::Layouts,
                    _ => PaletteMode::DeleteLayout,
                };
                self.palette = Some(Palette {
                    mode,
                    query: String::new(),
                    computed_for: None,
                    items: Vec::new(),
                    selected: 0,
                    slash: None,
                });
            }
            Command::Fold(op) => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    let at = tab.cursor.min(tab.text.len());
                    if let Some(to) = tab.folds.apply(&tab.text, at, op) {
                        tab.place_cursor = Some(to);
                    }
                    tab.focus = true;
                }
            }
            Command::InsertTable => {
                if current.is_some() {
                    self.dialog = Some(Dialog::InsertTable {
                        rows: 2,
                        columns: 3,
                    });
                }
            }
            Command::Table(op) => {
                let Some(tab) = self.current() else { return };
                match table::apply(&tab.text, tab.cursor.min(tab.text.len()), op) {
                    Some(Ok(edit)) => self.apply_edit(ctx, &edit),
                    Some(Err(e)) => self.toast(e),
                    None => self.toast("表の中にカーソルを置いてください"),
                }
            }
            Command::SaveLayout => {
                self.dialog = Some(Dialog::SaveLayout {
                    name: String::new(),
                });
            }
            Command::GitCommit | Command::GitPull | Command::GitPush => {
                let root = self.vault.as_ref().map(|v| v.root().to_path_buf());
                if !self.git.repo {
                    self.toast("このvaultはgitのリポジトリの中にありません");
                } else if let Some(busy) = self.git.busy() {
                    self.toast(format!("git: {busy}"));
                } else if let Some(root) = root {
                    // 取り込む・送る前に、編集中の内容を保存しておく
                    self.save_all();
                    match cmd {
                        Command::GitPull => self.git.pull(&root, ctx),
                        Command::GitPush => self.git.push(&root, ctx),
                        _ => self.commit_message = Some(external::snapshot_message()),
                    }
                }
            }
        }
    }

    /// 1行の中だけを選択していれば、その文字（検索の欄に入れる）
    fn selected_line(&self, ctx: &egui::Context) -> Option<String> {
        let tab = self.current()?;
        let state = TextEdit::load_state(ctx, editor_id(&tab.path))?;
        let r = state.cursor.char_range()?.as_sorted_char_range();
        let (a, b) = (
            editor::byte_of_char(&tab.text, r.start.0),
            editor::byte_of_char(&tab.text, r.end.0),
        );
        let t = &tab.text[a..b];
        (!t.is_empty() && !t.contains('\n')).then(|| t.to_string())
    }

    /// UTF-8 でないノートを開いているとき、読み取り専用であることと変換のボタンを出す。
    fn encoding_banner(&mut self, ui: &mut egui::Ui) {
        let Some((path, encoding)) = self
            .tabs
            .get(self.active)
            .and_then(|t| Some((t.path.clone(), t.encoding?)))
        else {
            return;
        };
        let colors = self.theme.colors(self.cfg.dark);
        let mut convert = false;
        egui::Frame::NONE
            .fill(colors.warn_bg)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let title = if encoding == "UTF-8" {
                    "このノートには、UTF-8 として読めない部分があります。読み取り専用で開いています。".to_string()
                } else {
                    format!("このノートは UTF-8 ではありません（{encoding} と推定）。読み取り専用で開いています。")
                };
                ui.label(RichText::new(title).strong());
                ui.weak("文字が壊れないように、編集も、改名に合わせたリンクの書き換えもしません。編集するには UTF-8 に変換してください。");
                convert = ui.button("UTF-8 に変換…").clicked();
            });
        ui.add_space(4.0);
        if convert {
            self.dialog = Some(Dialog::ToUtf8 {
                path,
                encoding,
                preview: None,
            });
        }
    }

    /// 未保存の編集中に外部でノートが書き換えられたときの選択肢を出す。
    fn conflict_banner(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(disk) = tab.conflict.clone() else {
            return;
        };
        let colors = self.theme.colors(self.cfg.dark);
        let mut choice = None;
        egui::Frame::NONE
            .fill(colors.warn_bg)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("このノートは、編集中に外部（別のアプリや同期）で変更されました。").strong());
                ui.weak("保存を止めています。どちらの内容を残すか選んでください。どれを選んでも、消える側の内容は履歴に残ります。");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("外部の変更を読み込む").on_hover_text("自分の編集を破棄（履歴に残す）").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("自分の編集で上書き").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("両方残す").on_hover_text("自分の編集を別名のノートとして保存し、外部の変更を読み込む").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("差分を見る").on_hover_text("履歴から比べる").clicked() {
                        choice = Some(3);
                    }
                });
            });
        ui.add_space(4.0);
        let Some(choice) = choice else { return };
        let idx = self.active;
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let tab = &mut self.tabs[idx];
        match choice {
            0 => {
                let _ = robsidian_core::history::snapshot_with(
                    vault.root(),
                    &tab.path,
                    &tab.text,
                    vault.history_limits,
                );
                tab.set_text(disk.clone());
                tab.base = disk;
                tab.dirty = false;
                tab.edited_at = None;
                tab.conflict = None;
            }
            1 => {
                tab.base.clone_from(&disk);
                tab.conflict = None;
                // UTF-8 でないファイルは core が上書きを断る。編集が消えないよう、競合のままにする
                if tab.encoding.is_some() {
                    tab.conflict = Some(disk);
                    self.toast(
                        "UTF-8 ではないファイルは上書きできません。先に UTF-8 に変換してください",
                    );
                    return;
                }
                self.save_tab(idx);
                if let Some(tab) = self.tabs.get_mut(idx).filter(|t| t.dirty) {
                    // 保存できなかった
                    tab.conflict.get_or_insert(disk);
                }
            }
            2 => {
                let stem = tab.path.strip_suffix(".md").unwrap_or(&tab.path);
                let stamp = chrono::Local::now().format("%Y-%m-%d %H%M%S");
                let copy = format!("{stem} (競合 {stamp})");
                match vault.create_note(&copy, &tab.text) {
                    Ok(created) => {
                        tab.set_text(disk.clone());
                        tab.base = disk;
                        tab.dirty = false;
                        tab.edited_at = None;
                        tab.conflict = None;
                        self.generation += 1;
                        self.toast(format!("自分の編集を「{created}」に保存しました"));
                    }
                    Err(e) => self.toast(format!("別名で保存できません: {e:#}")),
                }
            }
            _ => {
                // 外部の内容を履歴に入れておくと、履歴ダイアログで自分の編集と比べられる
                let path = tab.path.clone();
                let _ = robsidian_core::history::snapshot_with(
                    vault.root(),
                    &path,
                    &disk,
                    vault.history_limits,
                );
                self.open_history(&path);
            }
        }
    }

    /// 開いているノートが読み取り専用（UTF-8 でない）なら、知らせて true を返す。
    /// ファイルを作るなど、本文を戻すだけでは済まない操作の前に確かめる
    fn refuse_read_only(&mut self, path: &str) -> bool {
        let read_only = self
            .tabs
            .iter()
            .any(|t| t.path == path && t.encoding.is_some());
        if read_only {
            self.toast(READ_ONLY);
        }
        read_only
    }

    /// 「コアプラグイン」のオン・オフを反映する
    fn apply_features(&mut self) {
        let f = self.cfg.features;
        preview::set_features(&f);
        // プレビューとエディタの組版をやり直す
        self.generation += 1;
        for tab in &mut self.tabs {
            tab.relayout();
            tab.preview = None;
        }
        if !f.bases {
            self.base_view = None;
        }
        if !f.canvas {
            self.canvas_view = None;
        }
        if !f.audio {
            self.player = None;
        }
        if !f.graph {
            self.show_graph = false;
        }
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Open(path, line) => self.open_note(&path, line),
            Action::OpenExternal(path) if path.ends_with(".base") && self.cfg.features.bases => {
                self.base_view = Some(crate::base_view::BaseView::new(path));
                self.canvas_view = None;
                self.show_graph = false;
            }
            Action::OpenExternal(path) if path.ends_with(".canvas") && self.cfg.features.canvas => {
                self.canvas_view = Some(crate::canvas_view::CanvasView::new(path));
                self.base_view = None;
                self.show_graph = false;
            }
            Action::OpenExternal(path) => self.open_external(&path),
            Action::ReplaceAll(text) => self.open_replace_all(text),
            Action::FollowLink { target, from } => self.follow_link(&target, &from, ctx),
            Action::PlayAudio(path) => self.toggle_audio(&path),
            Action::RunPlugin(pi, ci) => self.run_plugin(pi, ci, ctx),
            Action::NewCanvas => {
                let body = robsidian_core::canvas::to_json(&Default::default());
                self.create_file("無題のキャンバス", "canvas", &body, ctx);
            }
            Action::NewBase => {
                let body = "views:\n  - type: table\n    name: 表\n";
                self.create_file("無題のベース", "base", body, ctx);
            }
            Action::ActivateIn(pane, i) => {
                if i < self.tabs.len() {
                    self.active = i;
                    self.panes.focused = pane;
                    self.show_graph = false;
                    self.completion = None;
                }
            }
            Action::Daily(date) => {
                let missing = self.vault.as_ref().and_then(|v| {
                    let path = v.daily_path(date);
                    (!v.abs(&path).exists()).then_some(path)
                });
                match missing {
                    Some(path) => self.dialog = Some(Dialog::CreateDaily { date, path }),
                    None => self.open_daily(date),
                }
            }
            Action::CloseIn(pane, i) => self.close_in(pane, i),
            Action::CloseOthers(pane, path) => self.close_others(pane, &path),
            Action::TogglePin(path) => self.panes.toggle_pin(&path),
            Action::SplitWith(path, from, target, dir) => {
                let id = self.panes.split_with(&path, from, target, dir);
                self.focus_pane(id);
            }
            Action::MoveTab(path, from, pane, before) => {
                self.panes.move_tab(&path, from, pane, before.as_deref());
                if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
                    self.active = i;
                    self.show_graph = false;
                    self.completion = None;
                }
            }
            Action::ClosePane(id) => self.close_pane(id),
            Action::RenameProperty(old, new) => self.rename_property(&old, &new, ctx),
            Action::MoveFiles(paths, dir) => self.move_files(&paths, &dir),
            Action::Import(paths, dir) => self.import_files(&paths, &dir),
            Action::Attach(paths) => self.attach_files(&paths, ctx),
            Action::Duplicate(path) => {
                self.save_all();
                let Some(vault) = self.vault.as_mut() else {
                    return;
                };
                match vault.duplicate(&path) {
                    Ok(copy) => {
                        self.generation += 1;
                        if is_note_path(&copy) {
                            self.open_note(&copy, None);
                        }
                        self.toast(format!("複製しました: {copy}"));
                    }
                    Err(e) => self.toast(format!("複製できません: {e:#}")),
                }
            }
            Action::RevealInOs(path) => {
                let Some(vault) = &self.vault else { return };
                if !crate::open::reveal(&vault.abs(&path)) {
                    self.toast("OS のファイル一覧を開けません");
                }
            }
            Action::RemoveSearch(i) => {
                if i < self.workspace.searches.len() {
                    self.workspace.searches.remove(i);
                    self.save_workspace();
                }
            }
            Action::MarkBlock {
                path,
                line,
                text,
                id,
            } => self.mark_block(&path, line, &text, &id),
            Action::PluginComplete {
                plugin,
                id,
                path,
                start,
                prefix,
                line,
            } => {
                use robsidian_core::plugin::{Kind, NoteInfo, Request};
                let (Some(p), Some(root)) = (
                    self.plugins.find(&plugin).cloned(),
                    self.vault.as_ref().map(|v| v.root().to_path_buf()),
                ) else {
                    return;
                };
                let mut req = Request::new(Kind::Completion, &id, &root);
                req.note = Some(NoteInfo {
                    path: path.clone(),
                    text: None,
                    selection: None,
                    line: Some(line),
                });
                req.prefix = Some(prefix.clone());
                let origin = crate::plugins::Origin::Completion {
                    plugin,
                    path,
                    start,
                    prefix,
                };
                self.plugins.spawn(&p, req, origin, ctx);
            }
            Action::Search(_) if !self.cfg.features.search => {
                self.toast("検索は設定（コアプラグイン）でオフになっています");
            }
            Action::History(_) if !self.cfg.features.file_recovery => {
                self.toast("ファイル復元は設定（コアプラグイン）でオフになっています");
            }
            Action::ToggleBookmark(_) if !self.cfg.features.bookmarks => {
                self.toast("ブックマークは設定（コアプラグイン）でオフになっています");
            }
            Action::Search(query) => {
                self.search_query = query;
                self.cfg.show_left = true;
                self.left_tab = LeftTab::Search;
            }
            Action::Dialog(d) => self.dialog = Some(d),
            Action::OpenVault(path) => self.open_vault(path, ctx),
            Action::Run(cmd) => self.run(cmd, ctx),
            Action::History(path) => self.open_history(&path),
            Action::Vim(cmd) => self.vim_command(cmd, ctx),
            Action::ToggleTask(path, line, text) => self.toggle_task(&path, line, &text, ctx),
            Action::Toast(msg) => self.toast(msg),
            Action::PasteImage(image) => self.paste_image(&image),
            Action::LinkMentions(mentions, target) => self.link_mentions(&mentions, &target),
            Action::ToggleBookmark(path) => self.toggle_bookmark(&path),
            Action::RunUser(i) => self.run_user(i, ctx),
            Action::Slash(path, pos) => {
                self.palette = Some(Palette {
                    mode: PaletteMode::Commands,
                    query: String::new(),
                    computed_for: None,
                    items: Vec::new(),
                    selected: 0,
                    slash: Some((path, pos)),
                });
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if self.dialog.is_some()
            || self.history.is_some()
            || self.settings.is_some()
            || self.trust_prompt.is_some()
            || self.commit_message.is_some()
            || self.replace_all.is_some()
            || self.unused.is_some()
        {
            return;
        }
        // Vimのノーマルモードで編集中は、Ctrl+D（半画面移動）をエディタに渡す
        let vim_normal = self.cfg.vim
            && self.vim.mode != vim::Mode::Insert
            && self
                .current()
                .is_some_and(|t| ctx.memory(|m| m.has_focus(editor_id(&t.path))));
        ctx.input_mut(|input| {
            // ユーザーコマンドを先に見る（修飾キーまで完全一致。組み込みより具体的な指定なので優先する）
            for &(pi, ci, key) in &self.plugins.keys {
                if external::consume_exact(input, key) {
                    actions.push(Action::RunPlugin(pi, ci));
                }
            }
            for (i, key) in self.user_cmds.keys.iter().enumerate() {
                if key.is_some_and(|k| external::consume_exact(input, k)) {
                    actions.push(Action::RunUser(i));
                }
            }
            for (cmd, key) in self.keys.iter() {
                if !cmd.enabled(&self.cfg.features) {
                    continue;
                }
                // Ctrl+D（半画面移動）と Ctrl+O（ジャンプリスト）はエディタに渡す
                let vim_key = key.modifiers == Modifiers::COMMAND
                    && matches!(key.logical_key, Key::D | Key::O);
                if vim_normal && vim_key {
                    continue;
                }
                if input.consume_shortcut(&key) {
                    actions.push(Action::Run(cmd));
                }
            }
        });
    }

    fn apply_style(&mut self, ctx: &egui::Context) {
        let key = (self.cfg.dark, self.cfg.font_size, self.theme.generation);
        if self.applied_style == Some(key) {
            return;
        }
        self.applied_style = Some(key);
        ctx.set_theme(if self.cfg.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        // テーマ設定ファイルの色（既定の色から作り直すので、指定を消せば元に戻る）
        ctx.style_mut_of(egui::Theme::Dark, |s| s.visuals = self.theme.visuals(true));
        ctx.style_mut_of(egui::Theme::Light, |s| {
            s.visuals = self.theme.visuals(false)
        });
        let size = self.cfg.font_size;
        ctx.all_styles_mut(|style| {
            use egui::{FontFamily::Proportional, FontId, TextStyle};
            style
                .text_styles
                .insert(TextStyle::Body, FontId::new(size - 1.0, Proportional));
            style
                .text_styles
                .insert(TextStyle::Button, FontId::new(size - 1.0, Proportional));
            style
                .text_styles
                .insert(TextStyle::Small, FontId::new(size - 3.5, Proportional));
            style
                .text_styles
                .insert(TextStyle::Heading, FontId::new(size + 6.0, Proportional));
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(6.0, 3.0);
        });
    }

    // ---- 画面 ----

    /// スラッシュコマンドで入力した `/` を消す（コマンドを選んだとき）。
    fn remove_slash(&mut self, slash: Option<&(String, usize)>) {
        let Some((path, pos)) = slash else { return };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == *path) {
            if tab.text.get(*pos..pos + 1) == Some("/") {
                let mut text = tab.text.clone();
                text.replace_range(*pos..pos + 1, "");
                tab.set_text(text);
                tab.place_cursor = Some(*pos);
                tab.focus = true;
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
            }
        }
    }
}

/// ノートごとのエディタのID（TextEditの状態の保存先）。
/// 本文の左右の余白。「読みやすい行幅」が有効なら、本文が最大幅に収まるよう中央に寄せる。
fn side_margin(available: f32, cfg: &Config) -> f32 {
    const MIN: f32 = 24.0;
    if cfg.readable_width {
        ((available - cfg.max_width) / 2.0).max(MIN)
    } else {
        MIN
    }
}

/// エディタの選択範囲（バイト位置）。選択が無ければカーソル位置の空の範囲。
fn selection_bytes(ctx: &egui::Context, tab: &Tab) -> std::ops::Range<usize> {
    let state = TextEdit::load_state(ctx, editor_id(&tab.path));
    match state.and_then(|s| s.cursor.char_range()) {
        Some(r) => {
            let a = editor::byte_of_char(&tab.text, r.primary.index.0);
            let b = editor::byte_of_char(&tab.text, r.secondary.index.0);
            a.min(b)..a.max(b)
        }
        None => {
            let c = tab.cursor.min(tab.text.len());
            c..c
        }
    }
}

thread_local! {
    /// 描いている（なければフォーカスのある）ペインの番号。同じノートを2つのペインに出したとき、
    /// エディタの状態（カーソル・スクロール・元に戻す）をペインごとに分けるため、エディタの id に含める
    static PANE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn editor_id(path: &str) -> egui::Id {
    editor_id_in(path, PANE.with(std::cell::Cell::get))
}

fn editor_id_in(path: &str, pane: usize) -> egui::Id {
    egui::Id::unique(("editor", path, pane))
}

/// 読み取り専用のノートを変えようとしたときの知らせ
const READ_ONLY: &str = "UTF-8 ではないノートは編集できません。先に UTF-8 に変換してください";

/// エディタの本文を書き換え、変更前の状態を「元に戻す」の履歴に積み、選択範囲を設定する。
fn replace_text_undoable(
    ctx: &egui::Context,
    tab: &mut Tab,
    text: String,
    select: std::ops::Range<usize>,
) {
    let id = editor_id(&tab.path);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let range = state.cursor.char_range().unwrap_or_default();
    let mut undoer = state.undoer();
    undoer.add_undo(&(range, tab.text.clone()));
    state.set_undoer(undoer);
    state.store(ctx, id);
    tab.set_text(text);
    tab.select = Some(select);
    tab.dirty = true;
    tab.edited_at = Some(Instant::now());
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // ホイールのスクロールを、egui がならして遅らせる前に、すぐ反映される形に直す
        if !self.cfg.smooth_scroll {
            crate::wheel::make_immediate(raw_input);
        }
    }

    /// 窓が隠れていても呼ばれる
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_requests(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let frame_start = std::time::Instant::now();
        self.ui_inner(ui);
        crate::profile::frame_end(frame_start.elapsed(), std::time::Duration::from_millis(8));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.on_exit_inner();
    }
}

impl App {
    fn ui_inner(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        self.poll_watcher(&ctx);
        self.autosave(&ctx);
        {
            let _t = crate::profile::span("poll_external");
            self.poll_external(&ctx);
        }
        self.updates.poll(&mut self.cfg, &ctx);
        self.plain_paste = self.plain_paste.saturating_sub(1);
        self.apply_style(&ctx);
        if self.slideshow.is_some() {
            self.slides_ui(ui, &ctx);
            self.toast_ui(&ctx);
            return;
        }
        // ウィンドウからフォーカスが外れたら即保存する
        if ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
        }) {
            self.save_all();
        }

        // 前のフレームから回した入力を先頭に戻し、IMEの変換状態を追う
        ctx.input_mut(|input| {
            if !self.deferred_events.is_empty() {
                let mut events = std::mem::take(&mut self.deferred_events);
                events.append(&mut input.events);
                input.events = events;
            }
            for event in &input.events {
                if let egui::Event::Ime(ime) = event {
                    self.ime_composing = match ime {
                        egui::ImeEvent::Preedit { text, .. } => !text.is_empty(),
                        _ => false,
                    };
                }
            }
        });
        let mut actions = Vec::new();
        self.receive_drop(&ctx);
        if self.palette.is_none() {
            self.shortcuts(&ctx, &mut actions);
            // マウスの「戻る/進む」ボタン
            let (back, forward) = ctx.input(|i| {
                (
                    i.pointer.button_pressed(egui::PointerButton::Extra1),
                    i.pointer.button_pressed(egui::PointerButton::Extra2),
                )
            });
            if back {
                actions.push(Action::Run(Command::GoBack));
            }
            if forward {
                actions.push(Action::Run(Command::GoForward));
            }
        }

        egui::Panel::bottom("status").show(ui, |ui| {
            let _t = crate::profile::span("status_bar");
            self.status_bar(ui)
        });
        if self.vault.is_some() && self.cfg.show_ribbon {
            egui::Panel::left("ribbon")
                .exact_size(40.0)
                .resizable(false)
                .show(ui, |ui| self.ribbon_ui(ui, &mut actions));
        }
        if self.vault.is_some() && self.cfg.show_left {
            egui::Panel::left("left")
                .default_size(250.0)
                .size_range(160.0..=500.0)
                .show(ui, |ui| {
                    let _t = crate::profile::span("left_panel");
                    self.left_panel(ui, &mut actions)
                });
        }
        // 右サイドバーに出すものが1つも無ければ（コアプラグインをオフにした）、出さない
        let f = self.cfg.features;
        let right_has_content = f.backlinks
            || f.related
            || f.outgoing_links
            || f.footnotes
            || f.outline
            || self
                .plugins
                .list
                .iter()
                .any(|p| !p.manifest.panel.is_empty());
        if self.vault.is_some()
            && self.cfg.show_right
            && right_has_content
            && !self.tabs.is_empty()
            && !self.show_graph
        {
            egui::Panel::right("right")
                .default_size(240.0)
                .size_range(160.0..=500.0)
                .show(ui, |ui| {
                    let _t = crate::profile::span("right_panel");
                    self.right_panel(ui, &mut actions)
                });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let _t = crate::profile::span("central");
            self.central(ui, &mut actions)
        });

        self.os_drop(&ctx, &mut actions);

        self.palette_ui(&ctx, &mut actions);
        self.dialog_ui(&ctx);
        self.history_ui(&ctx);
        self.unused_ui(&ctx);
        self.replace_all_ui(&ctx);
        self.external_ui(&ctx);
        self.settings_ui(&ctx);
        self.file_dialog.update(&ctx);
        if let Some(path) = self.file_dialog.take_picked() {
            actions.push(Action::OpenVault(path));
        }
        self.toast_ui(&ctx);

        for action in actions {
            self.apply(action, &ctx);
        }
        // 画面の部品が出したリンク（プレビューの Web のリンクなど）を開く
        let mut urls = Vec::new();
        ctx.output_mut(|out| {
            out.commands.retain(|cmd| {
                let egui::OutputCommand::OpenUrl(open) = cmd else {
                    return true;
                };
                urls.push(open.url.clone());
                false
            });
        });
        for url in urls {
            self.open_url(&url, &ctx);
        }
        self.persist_session();
        if !self.deferred_events.is_empty() {
            ctx.request_repaint();
        }
    }

    /// OS から落とされたファイルを受け取る。ドラッグしている間はポインタの場所が届かない（winit）ので、
    /// 離した後にポインタの場所が分かるか、少し待つまで、どこに落ちたかを決めない
    fn receive_drop(&mut self, ctx: &egui::Context) {
        const WAIT: Duration = Duration::from_millis(500);
        let (dropped, moved) = ctx.input(|i| {
            let files = &i.raw.dropped_files;
            let paths: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
            let moved = |e: &egui::Event| matches!(e, egui::Event::PointerMoved(_));
            (paths, i.events.iter().any(moved))
        });
        // 確認の窓を開いている間は受け取らない
        if !dropped.is_empty() && self.vault.is_some() && self.dialog.is_none() {
            let (paths, _) = self
                .dropped
                .get_or_insert_with(|| (Vec::new(), Instant::now()));
            paths.extend(dropped);
        }
        if let Some((paths, _)) = self
            .dropped
            .take_if(|(_, at)| moved || at.elapsed() >= WAIT)
        {
            self.landing = paths;
        } else if self.dropped.is_some() {
            ctx.request_repaint_after(WAIT);
        }
    }

    /// 一覧の上でなければ、落とされたファイルを開いているノートに添付する。ドラッグ中は案内を出す
    fn os_drop(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let landing = std::mem::take(&mut self.landing);
        let imported = actions.iter().any(|a| matches!(a, Action::Import(..)));
        if !landing.is_empty() && !imported {
            actions.push(Action::Attach(landing));
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering && self.vault.is_some() && self.dialog.is_none() {
            let text = match self.current() {
                Some(tab) => format!(
                    "離すと「{}」に添付します（左の一覧の上なら、そのフォルダに写します）",
                    tab.title()
                ),
                None => "離すと vault に写します".to_string(),
            };
            let rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("os-drop"),
            ));
            let style = ctx.global_style();
            let font = egui::TextStyle::Heading.resolve(&style);
            let color = style.visuals.strong_text_color();
            let galley = painter.layout_no_wrap(text, font, color);
            let back = egui::Rect::from_center_size(
                egui::pos2(rect.center().x, rect.bottom() - 60.0),
                galley.size() + egui::vec2(28.0, 18.0),
            );
            painter.rect_filled(back, 6.0, style.visuals.window_fill);
            let at = back.center() - galley.size() * 0.5;
            painter.galley(at, galley, color);
        }
    }

    fn on_exit_inner(&mut self) {
        self.save_all();
        self.cfg.open_tabs = self.tabs.iter().map(|t| t.path.clone()).collect();
        self.cfg.active_tab = self.active;
        self.cfg.save();
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod ui_tests;
