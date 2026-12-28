//! アプリ本体: 状態管理と画面全体のレイアウト。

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
use eframe::egui::{
    self, Align, Align2, Key, KeyboardShortcut, Layout, Modifiers, RichText, ScrollArea, TextEdit,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use notify::Watcher as _;
use robsidian_core::table::{self, Op};
use robsidian_core::usercmd::{self, Input, Output, UserCommand};
use robsidian_core::vault::{file_name, is_note_path, parent_dir};
use robsidian_core::{block, parse, search, Heading, Mention, NoteHit, Vault};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[path = "tree.rs"]
mod tree;

/// 埋め込んだノートの、まだ測っていないときの高さと、描く高さの上限
const EMBED_ESTIMATE: f32 = 120.0;
const EMBED_MAX: f32 = 640.0;
const RESCAN_DELAY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    QuickSwitch,
    Palette,
    SearchAll,
    NewNote,
    Daily,
    Save,
    CloseTab,
    CloseOthers,
    ReopenTab,
    TogglePin,
    NextTab,
    PrevTab,
    ToggleView,
    ToggleGraph,
    ToggleLeft,
    ToggleRight,
    FollowLink,
    Rename,
    Delete,
    History,
    GoBack,
    GoForward,
    ToggleBookmark,
    InsertTemplate,
    NewFromTemplate,
    OpenVault,
    Find,
    Replace,
    /// vault 全体の置換
    ReplaceAll,
    FindNext,
    FindPrev,
    Settings,
    ToggleVim,
    ToggleSplit,
    SplitDown,
    ClosePane,
    SwapPane,
    AddProperty,
    ToggleTheme,
    Rescan,
    GitCommit,
    GitPull,
    GitPush,
    RandomNote,
    UniqueNote,
    ExtractNote,
    MergeNote,
    SaveLayout,
    OpenLayout,
    DeleteLayout,
    Slides,
    Record,
    /// 見出しの折りたたみ
    Fold(fold::Op),
    InsertTable,
    /// カーソルのある表の、行と列の操作
    Table(Op),
    RenameHeading,
    UnusedFiles,
    Print,
}

const CTRL: Modifiers = Modifiers::COMMAND;
/// 同じノートを開いている間、関連ノートを計算し直すまでの間隔
const RELATED_REFRESH: Duration = Duration::from_secs(5);
const CTRL_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
/// 戻る / 進むの修飾キー。macOS では Option+← が単語の移動なので、Obsidian と同じ Cmd+Option にする
const NAV: Modifiers = if cfg!(target_os = "macos") {
    Modifiers::COMMAND.plus(Modifiers::ALT)
} else {
    Modifiers::ALT
};

/// (コマンド, 表示名, ショートカット)。Shift付きを先に並べること（先に一致した方が勝つ）。
impl Command {
    /// コマンドパレットで英語でも検索できるようにするための語（小文字、空白区切り）。
    fn keywords(self) -> &'static str {
        match self {
            Command::QuickSwitch => "open note quick switcher",
            Command::Palette => "command palette",
            Command::SearchAll => "search find grep",
            Command::NewNote => "new note create",
            Command::Daily => "daily note today journal",
            Command::Save => "save",
            Command::CloseTab => "close tab",
            Command::CloseOthers => "close other tabs",
            Command::ReopenTab => "reopen closed tab undo close",
            Command::TogglePin => "pin unpin tab",
            Command::RenameHeading => "rename heading",
            Command::Print => "print pdf export html browser",
            Command::UnusedFiles => "unused attachments files clean up orphan images",
            Command::NextTab => "next tab",
            Command::PrevTab => "previous prev tab",
            Command::ToggleView => "toggle view mode live source preview split",
            Command::ToggleGraph => "graph view",
            Command::ToggleLeft => "toggle left sidebar files",
            Command::ToggleRight => "toggle right sidebar backlinks outline",
            Command::FollowLink => "follow link open",
            Command::Rename => "rename move",
            Command::Delete => "delete trash remove",
            Command::History => "history restore version undo diff",
            Command::GoBack => "go back navigate previous",
            Command::GoForward => "go forward navigate next",
            Command::ToggleBookmark => "bookmark star favorite pin",
            Command::InsertTemplate => "insert template",
            Command::NewFromTemplate => "new note from template create",
            Command::Find => "find in note search",
            Command::Replace => "replace in note find",
            Command::ReplaceAll => "replace all notes vault search substitute",
            Command::FindNext => "find next match",
            Command::FindPrev => "find previous match",
            Command::Settings => "settings preferences options config",
            Command::ToggleVim => "vim modal keybindings normal mode",
            Command::ToggleSplit => "split pane right side by side",
            Command::SplitDown => "split pane down below vertical",
            Command::ClosePane => "close pane unsplit",
            Command::SwapPane => "switch pane focus next other",
            Command::AddProperty => "add property frontmatter metadata yaml",
            Command::OpenVault => "open vault folder",
            Command::ToggleTheme => "theme dark light",
            Command::Rescan => "rescan reload refresh index",
            Command::RandomNote => "random note open shuffle",
            Command::UniqueNote => "unique note zettelkasten timestamp new create",
            Command::ExtractNote => "extract selection heading note composer split refactor",
            Command::MergeNote => "merge note composer combine join",
            Command::SaveLayout => "save workspace layout tabs",
            Command::OpenLayout => "open load workspace layout tabs",
            Command::DeleteLayout => "delete remove workspace layout",
            Command::Slides => "slides presentation present slideshow",
            Command::Record => "audio recorder record voice microphone",
            Command::Fold(op) => match op {
                fold::Op::CloseAll => "fold all headings collapse",
                fold::Op::OpenAll => "unfold all headings expand",
                _ => "fold unfold heading toggle collapse",
            },
            Command::InsertTable => "insert table new markdown",
            Command::Table(op) => match op {
                Op::RowAbove => "table row above insert add",
                Op::RowBelow => "table row below insert add",
                Op::RowUp => "table row up move",
                Op::RowDown => "table row down move",
                Op::RowDelete => "table row delete remove",
                Op::ColumnBefore => "table column left insert add",
                Op::ColumnAfter => "table column right insert add",
                Op::ColumnLeft => "table column left move",
                Op::ColumnRight => "table column right move",
                Op::ColumnDelete => "table column delete remove",
                Op::AlignLeft => "table align left",
                Op::AlignCenter => "table align center",
                Op::AlignRight => "table align right",
                Op::Format => "table format tidy align",
            },
            Command::GitCommit => "git commit snapshot save version",
            Command::GitPull => "git pull fetch sync download remote",
            Command::GitPush => "git push sync upload remote",
        }
    }
}

type CommandEntry = (Command, &'static str, Option<(Modifiers, Key)>);

impl Command {
    /// 設定の「コアプラグイン」でオフにされていないか
    fn enabled(self, f: &crate::config::Features) -> bool {
        match self {
            Command::RandomNote => f.random_note,
            Command::UniqueNote => f.unique_note,
            Command::ExtractNote | Command::MergeNote => f.note_composer,
            Command::SaveLayout | Command::OpenLayout | Command::DeleteLayout => f.workspaces,
            Command::Slides => f.slides,
            Command::Record => f.audio,
            Command::Palette => f.command_palette,
            Command::QuickSwitch => f.quick_switcher,
            Command::SearchAll | Command::ReplaceAll => f.search,
            Command::Daily => f.daily_notes,
            Command::ToggleGraph => f.graph,
            Command::History => f.file_recovery,
            Command::ToggleBookmark => f.bookmarks,
            Command::InsertTemplate | Command::NewFromTemplate => f.templates,
            Command::AddProperty => f.properties,
            _ => true,
        }
    }
}
const COMMANDS: &[CommandEntry] = &[
    (
        Command::Palette,
        "コマンドパレット",
        Some((CTRL_SHIFT, Key::P)),
    ),
    (
        Command::SearchAll,
        "vault全体を検索",
        Some((CTRL_SHIFT, Key::F)),
    ),
    (Command::PrevTab, "前のタブ", Some((CTRL_SHIFT, Key::Tab))),
    (
        Command::QuickSwitch,
        "ノートを開く（クイックスイッチャー）",
        Some((CTRL, Key::P)),
    ),
    (Command::NewNote, "新規ノート", Some((CTRL, Key::N))),
    (
        Command::Daily,
        "今日のデイリーノートを開く",
        Some((CTRL, Key::D)),
    ),
    (Command::Save, "保存", Some((CTRL, Key::S))),
    (
        Command::ReopenTab,
        "閉じたタブを開き直す",
        Some((CTRL_SHIFT, Key::T)),
    ),
    (Command::CloseTab, "タブを閉じる", Some((CTRL, Key::W))),
    (
        Command::CloseOthers,
        "ほかのタブを閉じる（固定したものは残す）",
        None,
    ),
    (Command::TogglePin, "タブを固定 / 固定を外す", None),
    (Command::NextTab, "次のタブ", Some((CTRL, Key::Tab))),
    (
        Command::ToggleView,
        "表示モードの切り替え（ライブ → ソース → ソースとプレビュー → プレビュー）",
        Some((CTRL, Key::E)),
    ),
    (Command::ToggleGraph, "グラフビュー", Some((CTRL, Key::G))),
    (
        Command::ToggleLeft,
        "左サイドバーの表示切替",
        Some((CTRL, Key::Backslash)),
    ),
    (
        Command::ToggleRight,
        "右サイドバーの表示切替",
        Some((CTRL, Key::J)),
    ),
    (
        Command::FollowLink,
        "カーソル位置のリンクを開く",
        Some((CTRL, Key::Enter)),
    ),
    (
        Command::Rename,
        "現在のノートを改名/移動",
        Some((Modifiers::NONE, Key::F2)),
    ),
    (Command::Delete, "現在のノートをゴミ箱へ", None),
    (Command::History, "現在のノートの履歴（復元）", None),
    (Command::GoBack, "戻る", Some((NAV, Key::ArrowLeft))),
    (Command::GoForward, "進む", Some((NAV, Key::ArrowRight))),
    (Command::ToggleBookmark, "ブックマークに追加 / 解除", None),
    (Command::InsertTemplate, "テンプレートを挿入", None),
    (Command::NewFromTemplate, "テンプレートから新規ノート", None),
    (
        Command::FindPrev,
        "前の一致へ",
        Some((Modifiers::SHIFT, Key::F3)),
    ),
    (Command::Find, "ノート内を検索", Some((CTRL, Key::F))),
    (
        Command::ReplaceAll,
        "vault全体で置換",
        Some((CTRL_SHIFT, Key::H)),
    ),
    (Command::Replace, "ノート内で置換", Some((CTRL, Key::H))),
    (
        Command::FindNext,
        "次の一致へ",
        Some((Modifiers::NONE, Key::F3)),
    ),
    (Command::Settings, "設定", Some((CTRL, Key::Comma))),
    (Command::ToggleVim, "Vimキーバインドの切り替え", None),
    (
        Command::ToggleSplit,
        "右に分割（ペインを左右に並べる）",
        None,
    ),
    (Command::SplitDown, "下に分割（ペインを上下に並べる）", None),
    (Command::ClosePane, "このペインを閉じる", None),
    (Command::SwapPane, "次のペインへ移る", None),
    (Command::AddProperty, "プロパティを追加", None),
    (Command::OpenVault, "別のvaultを開く", Some((CTRL, Key::O))),
    (Command::ToggleTheme, "ダーク/ライト切替", None),
    (Command::Rescan, "vaultを再読み込み", None),
    (Command::RandomNote, "ランダムなノートを開く", None),
    (
        Command::UniqueNote,
        "ユニークノートを作成（日時の名前）",
        None,
    ),
    (
        Command::ExtractNote,
        "選択範囲（または見出しの節）を新しいノートに切り出す",
        None,
    ),
    (Command::MergeNote, "このノートを別のノートに結合", None),
    (
        Command::SaveLayout,
        "ワークスペース（タブと分割の配置）を保存",
        None,
    ),
    (Command::OpenLayout, "ワークスペースを開く", None),
    (Command::DeleteLayout, "ワークスペースを削除", None),
    (
        Command::Slides,
        "スライドとして表示（`---` で区切って全画面）",
        None,
    ),
    (Command::Record, "録音を開始 / 停止", None),
    (
        Command::Fold(fold::Op::Toggle),
        "見出しを折りたたむ / 開く",
        None,
    ),
    (
        Command::Fold(fold::Op::CloseAll),
        "見出しをすべて折りたたむ",
        None,
    ),
    (Command::Fold(fold::Op::OpenAll), "見出しをすべて開く", None),
    (
        Command::RenameHeading,
        "見出しを改名（リンクも書き換える）",
        None,
    ),
    (Command::Print, "ブラウザで開いて印刷（PDF）", None),
    (Command::UnusedFiles, "使っていない添付ファイルの整理", None),
    (Command::InsertTable, "表を挿入", None),
    (Command::Table(Op::RowAbove), "表: 上に行を追加", None),
    (Command::Table(Op::RowBelow), "表: 下に行を追加", None),
    (Command::Table(Op::RowUp), "表: 行を上へ移動", None),
    (Command::Table(Op::RowDown), "表: 行を下へ移動", None),
    (Command::Table(Op::RowDelete), "表: 行を削除", None),
    (Command::Table(Op::ColumnBefore), "表: 左に列を追加", None),
    (Command::Table(Op::ColumnAfter), "表: 右に列を追加", None),
    (Command::Table(Op::ColumnLeft), "表: 列を左へ移動", None),
    (Command::Table(Op::ColumnRight), "表: 列を右へ移動", None),
    (Command::Table(Op::ColumnDelete), "表: 列を削除", None),
    (
        Command::Table(Op::AlignLeft),
        "表: 列を左寄せ（もう一度で解除）",
        None,
    ),
    (
        Command::Table(Op::AlignCenter),
        "表: 列を中央寄せ（もう一度で解除）",
        None,
    ),
    (
        Command::Table(Op::AlignRight),
        "表: 列を右寄せ（もう一度で解除）",
        None,
    ),
    (Command::Table(Op::Format), "表: 桁をそろえる", None),
    (Command::GitCommit, "gitにスナップショットをコミット", None),
    (
        Command::GitPull,
        "gitでリモートの変更を取り込む（pull）",
        None,
    ),
    (Command::GitPush, "gitでリモートへ送る（push）", None),
];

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
    pub fn new(cc: &eframe::CreationContext<'_>, vault_arg: Option<PathBuf>) -> Self {
        Self::with_config(&cc.egui_ctx, Config::load(), vault_arg)
    }

    fn with_config(ctx: &egui::Context, cfg: Config, vault_arg: Option<PathBuf>) -> Self {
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

    fn toggle_bookmark(&mut self, path: &str) {
        let added = self.workspace.toggle_bookmark(path);
        self.save_workspace();
        let name = file_name(path).trim_end_matches(".md");
        self.toast(if added {
            format!("ブックマークに追加しました: {name}")
        } else {
            format!("ブックマークから外しました: {name}")
        });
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

    fn create_and_open(&mut self, name: &str) {
        self.create_from(name, None);
    }

    /// ノートを作って開く。`template` があれば、ノート名を `{{title}}` として展開した本文で作る。
    fn create_from(&mut self, name: &str, template: Option<&str>) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let title = file_name(name.trim().trim_end_matches('/')).trim_end_matches(".md");
        let body = template
            .and_then(|t| vault.render_template(t, title))
            .unwrap_or_default();
        match vault.create_note(name, &body) {
            Ok(path) => {
                self.generation += 1;
                self.open_note(&path, None);
            }
            Err(e) => self.toast(format!("作成できません: {e:#}")),
        }
    }

    fn follow_link(&mut self, target: &str, from: &str) {
        if editor::is_url(target) {
            return self.open_url(target);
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

    /// 新しいファイル（キャンバス・ベース）を、開いているノートと同じフォルダに作って開く。
    /// 同じ名前があれば「名前 1」「名前 2」…にする
    fn create_file(&mut self, stem: &str, ext: &str, body: &str, ctx: &egui::Context) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let dir = self
            .tabs
            .get(self.active)
            .map(|t| robsidian_core::vault::parent_dir(&t.path).to_string())
            .unwrap_or_default();
        let join = |name: &str| {
            if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            }
        };
        let mut path = join(&format!("{stem}.{ext}"));
        let mut n = 1;
        while vault.abs(&path).exists() {
            path = join(&format!("{stem} {n}.{ext}"));
            n += 1;
        }
        if let Err(e) = vault.write_file(&path, body.as_bytes()) {
            self.toast(format!("作れませんでした: {e:#}"));
            return;
        }
        self.generation += 1;
        self.apply(Action::OpenExternal(path), ctx);
    }

    /// リボン（左端のアイコンの列）。有効なコアプラグインのアイコンを並べ、下端に設定の歯車
    fn ribbon_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        use crate::ribbon::{button, Icon};
        let f = self.cfg.features;
        let recording = self.recorder.is_some();
        let size = 30.0;
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let items: [(bool, Icon, &str, Option<Action>); 11] = [
                (
                    f.quick_switcher,
                    Icon::QuickSwitch,
                    "ノートを開く（クイックスイッチャー） Ctrl+P",
                    Some(Action::Run(Command::QuickSwitch)),
                ),
                (
                    f.graph,
                    Icon::Graph,
                    "グラフビュー Ctrl+G",
                    Some(Action::Run(Command::ToggleGraph)),
                ),
                (
                    f.canvas,
                    Icon::Canvas,
                    "新しいキャンバスを作る",
                    Some(Action::NewCanvas),
                ),
                (
                    f.daily_notes,
                    Icon::Daily,
                    "今日のデイリーノート Ctrl+D",
                    Some(Action::Run(Command::Daily)),
                ),
                (
                    f.templates,
                    Icon::Template,
                    "テンプレートを挿入",
                    Some(Action::Run(Command::InsertTemplate)),
                ),
                (
                    f.command_palette,
                    Icon::Palette,
                    "コマンドパレット Ctrl+Shift+P",
                    Some(Action::Run(Command::Palette)),
                ),
                (
                    f.random_note,
                    Icon::Random,
                    "ランダムなノートを開く",
                    Some(Action::Run(Command::RandomNote)),
                ),
                (
                    f.bases,
                    Icon::Bases,
                    "新しいベースを作る",
                    Some(Action::NewBase),
                ),
                (
                    f.slides,
                    Icon::Slides,
                    "スライドとして表示",
                    Some(Action::Run(Command::Slides)),
                ),
                (
                    f.unique_note,
                    Icon::UniqueNote,
                    "ユニークノートを作成",
                    Some(Action::Run(Command::UniqueNote)),
                ),
                (
                    f.audio,
                    Icon::Mic,
                    if recording {
                        "録音を止めて、ノートに埋め込む"
                    } else {
                        "録音を始める"
                    },
                    Some(Action::Run(Command::Record)),
                ),
            ];
            for (on, icon, tip, action) in items {
                if !on {
                    continue;
                }
                let active = (icon == Icon::Mic && recording)
                    .then_some(egui::Color32::from_rgb(0xe9, 0x3e, 0x3e));
                if button(ui, icon, size, active).on_hover_text(tip).clicked() {
                    actions.extend(action);
                }
            }
            if f.workspaces {
                let resp = button(ui, Icon::Workspaces, size, None).on_hover_text("ワークスペース");
                egui::Popup::menu(&resp)
                    .align(egui::RectAlign::RIGHT_START)
                    .show(|ui| {
                        if ui.button("いまの配置を保存…").clicked() {
                            actions.push(Action::Run(Command::SaveLayout));
                        }
                        if ui.button("ワークスペースを開く…").clicked() {
                            actions.push(Action::Run(Command::OpenLayout));
                        }
                        if ui.button("ワークスペースを削除…").clicked() {
                            actions.push(Action::Run(Command::DeleteLayout));
                        }
                    });
            }
        });
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(6.0);
            if button(ui, Icon::Gear, size, None)
                .on_hover_text("設定 (Ctrl+,)")
                .clicked()
            {
                actions.push(Action::Run(Command::Settings));
            }
        });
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

    /// ノートのブロックの終わりに `^id` を書き足す（リンクの補完で選んだとき）。
    /// タブで開いていれば編集中の本文に、そうでなければファイルに書く
    fn mark_block(&mut self, path: &str, line: usize, label: &str, id: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let tab = self.tabs.iter_mut().find(|t| t.path == path);
        let source = match &tab {
            Some(t) => Some(t.text.clone()),
            None => vault.disk_text(path),
        };
        let Some(mut text) = source else {
            self.toast(format!("ノートが見つかりません: {path}"));
            return;
        };
        let Some((at, insert)) = find_block(&text, line, label).map(|b| b.add_id(&text, id)) else {
            self.toast("リンク先のブロックが見つからないので、目印（^id）を付けられませんでした");
            return;
        };
        text.insert_str(at, &insert);
        match tab {
            Some(tab) => {
                tab.set_text(text);
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
            }
            None => {
                let done = vault.write_note(path, &text);
                self.generation += 1;
                if let Err(e) = done {
                    self.toast(format!("目印（^id）を付けられませんでした: {e:#}"));
                }
            }
        }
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
    fn open_url(&mut self, url: &str) {
        if !crate::open::url(url) {
            self.toast(format!("開けない URL です: {url}"));
        }
    }

    fn rename(&mut self, old: &str, new: &str) {
        self.rename_all(&[(old.to_string(), new.to_string())]);
    }

    fn rename_heading(&mut self, path: &str, line: usize, old: &str, new: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        // 確認の窓を開いている間に、外部で変わっていたらやめる
        vault.reload(path);
        let same = vault.note(path).is_some_and(|n| {
            let mut headings = n.parsed.headings.iter();
            headings.any(|h| h.line == line && h.text == old)
        });
        if !same {
            self.toast("ノートが変わったため、見出しを改名しませんでした");
            return;
        }
        match vault.rename_heading(path, line, new) {
            Ok(done) => {
                self.generation += 1;
                self.sync_tabs();
                let others = done.updated.iter().filter(|p| *p != path).count();
                let mut msg = vec!["見出しを改名しました".to_string()];
                if others > 0 {
                    msg.push(format!("ほかの{others}件のノートのリンクを更新しました"));
                }
                msg.extend(skipped_message(&done.skipped));
                self.toast(msg.join("\n"));
            }
            Err(e) => self.toast(format!("改名できません: {e:#}")),
        }
    }

    /// 選んだファイルとフォルダを、フォルダ `dir` へ移す（リンクは追従する）
    fn move_files(&mut self, paths: &[String], dir: &str) {
        let dir = dir.trim().replace('\\', "/");
        let dir = dir.trim_matches('/');
        let moves: Vec<(String, String)> = tree::outermost(paths)
            .into_iter()
            .filter(|p| parent_dir(p) != dir)
            .map(|p| {
                let name = file_name(&p).to_string();
                let new = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                (p, new)
            })
            .collect();
        if moves
            .iter()
            .any(|(old, new)| new.starts_with(&format!("{old}/")))
        {
            self.toast("フォルダを、それ自身の中には移せません");
            return;
        }
        if let Some(vault) = &self.vault {
            if let Some((_, taken)) = moves.iter().find(|(_, new)| vault.abs(new).exists()) {
                self.toast(format!("移せません。同じ名前のものがあります: {taken}"));
                return;
            }
        }
        if !moves.is_empty() && self.rename_all(&moves) {
            self.files.selected.clear();
        }
    }

    /// ファイルとフォルダを移し、開いているタブや履歴を合わせる。移せたら true
    fn rename_all(&mut self, moves: &[(String, String)]) -> bool {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return false;
        };
        let done = match vault.rename_all(moves) {
            Ok(done) => done,
            Err(e) => {
                self.toast(format!("改名できません: {e:#}"));
                return false;
            }
        };
        self.generation += 1;
        for (old, new) in moves {
            let old = old.trim_matches('/');
            let new = new.trim().replace('\\', "/");
            let new = new.trim_matches('/');
            // `.md` を省いて改名したら、補われている
            let new = [new.to_string(), format!("{new}.md")]
                .into_iter()
                .find(|p| vault.note(p).is_some() || vault.abs(p).exists())
                .unwrap_or_else(|| new.to_string());
            for tab in &mut self.tabs {
                if let Some(moved) = workspace::moved_path(&tab.path, old, &new) {
                    tab.path = moved;
                }
            }
            self.workspace.renamed(old, &new);
            self.panes.rename(|p| workspace::moved_path(p, old, &new));
            let visited = self.nav_back.iter_mut().chain(self.nav_forward.iter_mut());
            let closed = self.closed.iter_mut().map(|c| &mut c.path);
            for path in visited.map(|(path, _)| path).chain(closed) {
                if let Some(moved) = workspace::moved_path(path, old, &new) {
                    *path = moved;
                }
            }
        }
        self.save_workspace();
        self.sync_tabs();
        let mut msg = Vec::new();
        if let [(_, new)] = moves {
            if parent_dir(&moves[0].0) != parent_dir(new) {
                msg.push(format!("移しました: {new}"));
            }
        } else {
            msg.push(format!("{}件を移しました", moves.len()));
        }
        if !done.updated.is_empty() {
            msg.push(format!(
                "{}件のノートのリンクを更新しました",
                done.updated.len()
            ));
        }
        msg.extend(skipped_message(&done.skipped));
        if !msg.is_empty() {
            self.toast(msg.join("\n"));
        }
        true
    }

    fn delete(&mut self, paths: &[String]) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut gone = Vec::new();
        let mut failed = None;
        for path in tree::outermost(paths) {
            match trash::delete(vault.abs(&path)) {
                Ok(()) => gone.push(path),
                Err(e) => failed = failed.or(Some(format!("{path}: {e}"))),
            }
        }
        if !gone.is_empty() {
            vault.rescan();
            self.generation += 1;
            for path in &gone {
                let prefix = format!("{path}/");
                self.tabs
                    .retain(|t| t.path != *path && !t.path.starts_with(&prefix));
                self.workspace.removed(path);
            }
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
            self.save_workspace();
        }
        self.toast(match (failed, gone.as_slice()) {
            (Some(e), _) => format!("ゴミ箱へ移動できません: {e}"),
            (None, [one]) => format!("ゴミ箱へ移動しました: {one}"),
            (None, many) => format!("{}件をゴミ箱へ移動しました", many.len()),
        });
    }

    /// OS から落とされたファイルを、フォルダ `dir` へ写す
    fn import_files(&mut self, paths: &[PathBuf], dir: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut added = 0;
        let mut failed = None;
        for path in paths {
            if vault.rel(path).is_some() {
                failed = Some("すでに vault の中にあります".to_string());
                continue;
            }
            match vault.import(path, dir) {
                Ok(_) => added += 1,
                Err(e) => failed = Some(format!("{e:#}")),
            }
        }
        if added > 0 {
            self.generation += 1;
        }
        self.toast(match failed {
            Some(e) => format!("{added}件を取り込みました。取り込めないものがあります: {e}"),
            None => format!("{added}件を取り込みました"),
        });
    }

    /// OS から落とされたファイルを添付フォルダに写し、開いているノートのカーソルの位置に埋め込む
    fn attach_files(&mut self, paths: &[PathBuf], ctx: &egui::Context) {
        let Some(note) = self.current().map(|t| t.path.clone()) else {
            return self.import_files(paths, "");
        };
        if self.refuse_read_only(&note) {
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut links = Vec::new();
        let mut failed = None;
        for path in paths {
            let name = path
                .file_name()
                .map_or(String::new(), |n| n.to_string_lossy().into());
            // vault の中のファイルなら、写さずにそれを指す
            let rel = match vault.rel(path).filter(|_| path.is_file()) {
                Some(rel) => Ok(rel),
                None => {
                    let to = vault.attachment_path(&note, &name);
                    vault.import(path, parent_dir(&to))
                }
            };
            match rel {
                Ok(rel) => links.push(embed_link(vault, &rel, &note)),
                Err(e) => failed = Some(format!("{e:#}")),
            }
        }
        if !links.is_empty() {
            self.generation += 1;
            let tab = &self.tabs[self.active];
            let at = tab.cursor.min(tab.text.len());
            let insert = links.join("\n");
            let end = at + insert.len();
            self.apply_edit(
                ctx,
                &edit::Edit {
                    range: at..at,
                    insert,
                    select: end..end,
                },
            );
        }
        if let Some(e) = failed {
            self.toast(format!("添付できないものがあります: {e}"));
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
                        self.follow_link(&target, &from);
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

    fn open_history(&mut self, path: &str) {
        if let Some(vault) = &self.vault {
            self.history = Some(HistoryView::new(vault.root(), path, self.git.repo));
        }
    }

    // ---- ユーザーコマンドとgit ----

    /// 設定ファイルの更新の確認と、実行中のコマンド・gitの結果の受け取り。
    fn poll_external(&mut self, ctx: &egui::Context) {
        let Some(root) = self.vault.as_ref().map(|v| v.root().to_path_buf()) else {
            return;
        };
        if let Some(err) = self.user_cmds.refresh(&root) {
            self.toast(err);
        }
        self.poll_plugins(&root, ctx);
        if let Some(err) = self.theme.refresh(&root) {
            self.toast(err);
        }
        // Mermaid図ができたら、プレビューを作り直す
        if self.mermaid.poll() {
            for tab in &mut self.tabs {
                tab.preview = None;
            }
        }
        let mut i = 0;
        while i < self.jobs.len() {
            match self.jobs[i].poll() {
                Some(result) => {
                    let job = self.jobs.remove(i);
                    self.finish_job(job, result, ctx);
                }
                None => i += 1,
            }
        }
        match self.git.poll(&root, ctx) {
            Some(GitEvent::Done(msg)) => self.toast(msg),
            Some(GitEvent::Failed(e)) => self.toast(format!("git: {e}")),
            Some(GitEvent::Quiet) | None => {}
        }
        // 自動のコミット・fetch（コミットの前に、編集中の内容を保存する）
        let (commit, fetch) = (self.cfg.git_auto_commit_mins, self.cfg.git_auto_fetch_mins);
        if (commit > 0 || fetch > 0) && self.git.repo {
            let typing = self.tabs.iter().any(|t| t.typing());
            if !typing {
                // 保存するのは、コミットする時だけ（ふだんは自動保存に任せる）
                let unsaved = self.tabs.iter().any(|t| t.dirty);
                if self.git.commit_due(commit, unsaved) {
                    self.save_all();
                    self.git.auto_commit(&root, ctx);
                }
                self.git.auto_fetch(&root, fetch, ctx);
                self.git.wake_for_auto(commit, fetch, ctx);
            }
        }
    }

    /// ユーザーコマンドを実行する。設定ファイルが未許可なら、先に許可を求める。
    fn run_user(&mut self, i: usize, ctx: &egui::Context) {
        let Some(root) = self.vault.as_ref().map(|v| v.root().to_path_buf()) else {
            return;
        };
        // 許可した内容と比べるので、最新の内容を読んでおく
        self.user_cmds.recheck();
        if let Some(err) = self.user_cmds.refresh(&root) {
            self.toast(err);
            return;
        }
        let Some(cmd) = self.user_cmds.list.get(i).cloned() else {
            return;
        };
        let Some(req) = self.prepare_user(cmd, ctx) else {
            return;
        };
        let trusted = self.cfg.trusted_commands.get(&root.display().to_string());
        if trusted != Some(&self.user_cmds.text) {
            self.trust_prompt = Some((req, self.user_cmds.text.clone()));
            return;
        }
        self.jobs.push(external::Job::spawn(req, root, ctx));
    }

    // ---- プラグイン（フェーズE1） ----

    /// プラグインのコマンドを実行する。未許可なら、先に許可を求める。
    fn run_plugin(&mut self, pi: usize, ci: usize, ctx: &egui::Context) {
        use robsidian_core::plugin::{Kind, NoteInfo, Request};
        let Some(root) = self.vault.as_ref().map(|v| v.root().to_path_buf()) else {
            return;
        };
        let Some(p) = self.plugins.list.get(pi).cloned() else {
            return;
        };
        let Some(cmd) = p.manifest.command.get(ci).cloned() else {
            return;
        };
        match crate::plugins::usable(&self.cfg, &root, &p) {
            crate::plugins::Usable::Disabled => {
                return self.toast(format!(
                    "プラグイン「{}」は設定でオフになっています",
                    p.manifest.name
                ));
            }
            crate::plugins::Usable::Untrusted => {
                self.plugin_trust = Some((p.id.clone(), Some((pi, ci))));
                return;
            }
            crate::plugins::Usable::Yes => {}
        }
        if cmd.input != Input::None && self.tabs.get(self.active).is_none() {
            return self.toast("ノートを開いてから実行してください");
        }
        // プラグインがファイルを読んでも編集中の内容が見えるよう、先に保存する
        self.save_tab(self.active);
        let mut req = Request::new(Kind::Command, &cmd.id, &root);
        let origin = match self.tabs.get(self.active) {
            Some(tab) => {
                let sel = selection_bytes(ctx, tab);
                req.note = Some(NoteInfo {
                    path: tab.path.clone(),
                    text: (cmd.input == Input::Note).then(|| tab.text.clone()),
                    selection: (cmd.input == Input::Selection)
                        .then(|| tab.text[sel.clone()].to_string()),
                    line: Some(tab.text[..sel.start].matches('\n').count() + 1),
                });
                crate::plugins::Origin::Command {
                    path: Some(tab.path.clone()),
                    version: tab.version,
                    range: sel,
                }
            }
            None => crate::plugins::Origin::Command {
                path: None,
                version: 0,
                range: 0..0,
            },
        };
        self.plugins.spawn(&p, req, origin, ctx);
    }

    /// プラグインの一覧の読み直し、イベントとパネルの実行、終わった実行の結果の反映
    fn poll_plugins(&mut self, root: &std::path::Path, ctx: &egui::Context) {
        use crate::plugins::{Origin, Output, Usable};
        use robsidian_core::plugin::{Kind, NoteInfo, Request};
        if self.plugins.refresh(root) {
            for (id, why) in self.plugins.broken.clone() {
                self.toast(format!("プラグイン「{id}」: {why}"));
            }
            for tab in &mut self.tabs {
                tab.preview = None;
            }
        }
        // 起動したままのプラグインのうち、オフにした・許可を取り消したものは止める
        for id in self.plugins.server_ids() {
            let ok = self
                .plugins
                .find(&id)
                .is_some_and(|p| crate::plugins::usable(&self.cfg, root, p) == Usable::Yes);
            if !ok {
                self.plugins.stop(&id);
            }
        }
        // 起動したままのプラグインからの問い合わせ・通知
        for (id, call) in self.plugins.host_calls() {
            self.answer_plugin(&id, call, ctx);
        }
        // 常駐するプラグインの返事は別スレッドから知らせが来ないので、待っているあいだは描き直して確かめる
        if self.plugins.waiting() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
        // イベント（保存・開いたとき）
        for (path, kind) in std::mem::take(&mut self.plugin_events) {
            let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
                continue;
            };
            let (text, version) = (tab.text.clone(), tab.version);
            for p in self.plugins.list.clone() {
                if !p.listens(kind) || crate::plugins::usable(&self.cfg, root, &p) != Usable::Yes {
                    continue;
                }
                let mut req = Request::new(Kind::Event, kind.name(), root);
                req.note = Some(NoteInfo {
                    path: path.clone(),
                    text: Some(text.clone()),
                    selection: None,
                    line: None,
                });
                let origin = Origin::Event {
                    path: path.clone(),
                    version,
                };
                self.plugins.spawn(&p, req, origin, ctx);
            }
        }
        // パネル: 開いているノートが変わったか、保存したら作り直す
        if self.cfg.show_right {
            if let Some(tab) = self.tabs.get(self.active) {
                // 本文は、パネルを作り直すときだけ複製する（描画のたびに長いノートを複製しないように）
                let (path, saves) = (tab.path.clone(), tab.saves);
                let active = self.active;
                for p in self.plugins.list.clone() {
                    if crate::plugins::usable(&self.cfg, root, &p) != Usable::Yes {
                        continue;
                    }
                    for panel in &p.manifest.panel {
                        let key = (p.id.clone(), panel.id.clone());
                        let fresh = self
                            .plugins
                            .panels
                            .get(&key)
                            .is_some_and(|x| x.note == path && x.saves == saves);
                        if fresh {
                            continue;
                        }
                        self.plugins.panels.insert(
                            key.clone(),
                            crate::plugins::Panel {
                                note: path.clone(),
                                saves,
                                output: Output::Running,
                            },
                        );
                        let mut req = Request::new(Kind::Panel, &panel.id, root);
                        req.note = Some(NoteInfo {
                            path: path.clone(),
                            text: self.tabs.get(active).map(|t| t.text.clone()),
                            selection: None,
                            line: None,
                        });
                        let origin = Origin::Panel {
                            key,
                            note: path.clone(),
                            saves,
                        };
                        self.plugins.spawn(&p, req, origin, ctx);
                    }
                }
            }
        }
        let mut blocks_done = false;
        for (job, result) in self.plugins.poll() {
            match &job.origin {
                Origin::Block(_) => blocks_done = true,
                Origin::Panel { .. } => {}
                Origin::Completion {
                    plugin,
                    path,
                    start,
                    prefix,
                } => {
                    // 入力がまだ同じときだけ候補を出す（失敗は、入力のたびに知らせると煩いので出さない）
                    let current = self.tabs.get(self.active).is_some_and(|t| t.path == *path);
                    let Ok(res) = result else { continue };
                    if let Some(c) = self.completion.as_mut().filter(|c| {
                        current
                            && c.plugin.as_ref() == Some(plugin)
                            && c.start == *start
                            && c.query == *prefix
                    }) {
                        c.items = res
                            .items
                            .into_iter()
                            .take(50)
                            .map(|i| CompletionItem {
                                insert: i.insert.unwrap_or_else(|| i.label.clone()),
                                label: i.label,
                                detail: i.detail.unwrap_or_default(),
                                mark: None,
                            })
                            .collect();
                        c.selected = 0;
                        ctx.request_repaint();
                    }
                }
                _ => self.finish_plugin(job, result, ctx),
            }
        }
        if blocks_done {
            for tab in &mut self.tabs {
                tab.preview = None;
            }
        }
    }

    /// 起動したままのプラグインからの問い合わせに答え、通知を反映する。
    /// 開いているノートは、保存前の内容を読ませ、書き換えもタブに反映する
    fn answer_plugin(
        &mut self,
        plugin_id: &str,
        call: robsidian_core::plugin::HostCall,
        ctx: &egui::Context,
    ) {
        let Some(id) = call.id else {
            // 通知
            match call.method.as_str() {
                "ui/notice" => {
                    if let Some(t) = call.params.get("text").and_then(|t| t.as_str()) {
                        self.toast(t.to_string());
                    }
                }
                "panel/refresh" => {
                    let panel = call.params.get("id").and_then(|v| v.as_str());
                    self.plugins.invalidate_panels(plugin_id, panel);
                }
                _ => {}
            }
            return;
        };
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let path_param = call
            .params
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        // 開いているタブのノート（名前だけでも探す）
        let open_tab = path_param.as_deref().and_then(|p| {
            let path = vault
                .note(p)
                .map(|n| n.path.clone())
                .or_else(|| vault.resolve(p, "").map(str::to_string))
                .unwrap_or_else(|| p.to_string());
            self.tabs.iter().position(|t| t.path == path)
        });
        let result = match (call.method.as_str(), open_tab) {
            ("vault/read", Some(i)) => Ok(serde_json::json!({
                "path": self.tabs[i].path,
                "text": self.tabs[i].text,
            })),
            ("vault/write", Some(i)) if self.tabs[i].encoding.is_some() => {
                Err(anyhow::anyhow!("{}: {READ_ONLY}", self.tabs[i].path))
            }
            ("vault/write", Some(i)) => match call.params.get("text").and_then(|v| v.as_str()) {
                Some(text) => {
                    let tab = &mut self.tabs[i];
                    let text = text.to_string();
                    let cursor = tab.cursor.min(text.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| text.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ctx, tab, text, cursor..cursor);
                    tab.plugin_edit = Some(tab.version);
                    Ok(serde_json::json!({"path": tab.path}))
                }
                None => Err(anyhow::anyhow!("vault/write: text がありません")),
            },
            (method, _) => {
                let r = robsidian_core::plugin::host_call(vault, method, &call.params);
                if r.is_ok() && method == "vault/write" {
                    self.generation += 1;
                }
                r
            }
        };
        // 失敗はプラグインに返す（続けて失敗するプラグインで通知が溢れないよう、通知はしない）
        self.plugins.reply(plugin_id, id, result);
    }

    /// プラグインのコマンド・イベントの結果（してほしいこと）を反映する
    fn finish_plugin(
        &mut self,
        job: crate::plugins::Job,
        result: anyhow::Result<robsidian_core::plugin::Response>,
        ctx: &egui::Context,
    ) {
        use crate::plugins::Origin;
        use robsidian_core::plugin::Action as P;
        let res = match result {
            Ok(r) => r,
            Err(e) => return self.toast(format!("{e:#}")),
        };
        let name = job.name.clone();
        // 書き換える対象のノートと、頼んだときの版
        let (path, version, range) = match &job.origin {
            Origin::Command {
                path,
                version,
                range,
            } => (path.clone(), *version, range.clone()),
            Origin::Event { path, version } => (Some(path.clone()), *version, 0..0),
            _ => (None, 0, 0..0),
        };
        let is_command = matches!(job.origin, Origin::Command { .. });
        for action in res.actions {
            match action {
                P::Notice { text } => {
                    let mut short: String = text.chars().take(500).collect();
                    if short.len() < text.len() {
                        short.push('…');
                    }
                    self.toast(short);
                }
                P::Open { path } => {
                    let found = self
                        .vault
                        .as_ref()
                        .and_then(|v| v.resolve(&path, "").map(str::to_string));
                    match found {
                        Some(p) => self.open_note(&p, None),
                        None => self.toast(format!("「{name}」: ノートが見つかりません: {path}")),
                    }
                }
                P::WriteNote { path: target, text } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == target) {
                        // 開いているノートは、タブの本文を置き換える（Ctrl+Z で戻せる）
                        let cursor = tab.cursor.min(text.len());
                        let cursor = (0..=cursor)
                            .rev()
                            .find(|&c| text.is_char_boundary(c))
                            .unwrap_or(0);
                        replace_text_undoable(ctx, tab, text, cursor..cursor);
                        tab.plugin_edit = Some(tab.version);
                        continue;
                    }
                    let Some(vault) = self.vault.as_mut() else {
                        continue;
                    };
                    match vault.write_note(&target, &text) {
                        Ok(()) => self.generation += 1,
                        Err(e) => self.toast(format!("「{name}」: 書けません: {e:#}")),
                    }
                }
                P::ReplaceNote { text } => {
                    self.apply_plugin_edit(&name, path.as_deref(), version, None, text, ctx);
                }
                P::ReplaceSelection { text } if is_command => {
                    let r = range.clone();
                    self.apply_plugin_edit(&name, path.as_deref(), version, Some(r), text, ctx);
                }
                P::Insert { text } if is_command => {
                    let r = range.end..range.end;
                    self.apply_plugin_edit(&name, path.as_deref(), version, Some(r), text, ctx);
                }
                P::ReplaceSelection { .. } | P::Insert { .. } => {
                    self.toast(format!(
                        "「{name}」: 選択範囲の置き換え・挿入はコマンドでだけ使えます"
                    ));
                }
            }
        }
    }

    /// プラグインによる本文の書き換え。`range` が None ならノート全体、Some ならその範囲を置き換える。
    /// 頼んだときから本文が変わっていたら反映しない。Ctrl+Z で戻せる
    fn apply_plugin_edit(
        &mut self,
        name: &str,
        path: Option<&str>,
        version: u64,
        range: Option<std::ops::Range<usize>>,
        text: String,
        ctx: &egui::Context,
    ) {
        let Some(path) = path else {
            return self.toast(format!("「{name}」: 書き換えるノートがありません"));
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) else {
            return self.toast(format!(
                "ノートが閉じられたので「{name}」の結果を反映しませんでした"
            ));
        };
        if tab.version != version {
            return self.toast(format!(
                "実行中にノートが変わったので「{name}」の結果を反映しませんでした"
            ));
        }
        let (new, select) = match range {
            None => {
                let cursor = tab.cursor.min(text.len());
                let cursor = (0..=cursor)
                    .rev()
                    .find(|&c| text.is_char_boundary(c))
                    .unwrap_or(0);
                (text, cursor..cursor)
            }
            Some(r) if r.end <= tab.text.len() => {
                let mut body = tab.text.clone();
                body.replace_range(r.clone(), &text);
                let end = r.start + text.len();
                (body, r.start..end)
            }
            Some(_) => return,
        };
        replace_text_undoable(ctx, tab, new, select);
        tab.plugin_edit = Some(tab.version);
        tab.focus = true;
    }
    /// 実行に使う入力（選択範囲・本文）と環境を、いまのエディタの状態から決める。
    fn prepare_user(&mut self, cmd: UserCommand, ctx: &egui::Context) -> Option<external::Request> {
        let uses_note =
            cmd.input != Input::None || matches!(cmd.output, Output::Replace | Output::Insert);
        if uses_note && self.tabs.get(self.active).is_none() {
            self.toast("ノートを開いてから実行してください");
            return None;
        }
        // $ROB_FILE を読むコマンドが編集中の内容を見られるよう、先に保存する
        self.save_tab(self.active);
        let Some(tab) = self.tabs.get(self.active) else {
            return Some(external::Request {
                cmd,
                env: usercmd::Env::default(),
                path: None,
                version: 0,
                range: 0..0,
                input: String::new(),
            });
        };
        let sel = selection_bytes(ctx, tab);
        let (range, input) = match cmd.input {
            Input::Note => (0..tab.text.len(), tab.text.clone()),
            Input::Selection => (sel.clone(), tab.text[sel].to_string()),
            Input::None => (sel, String::new()),
        };
        let line = tab.text[..range.start].matches('\n').count() + 1;
        Some(external::Request {
            cmd,
            env: usercmd::Env {
                note: Some(tab.path.clone()),
                line: Some(line),
            },
            path: Some(tab.path.clone()),
            version: tab.version,
            range,
            input,
        })
    }

    /// 終わったユーザーコマンドの出力を反映する。
    fn finish_job(
        &mut self,
        job: external::Job,
        result: anyhow::Result<usercmd::Finished>,
        ctx: &egui::Context,
    ) {
        let name = &job.name;
        let done = match result {
            Ok(done) => done,
            // 止めた・上限で止まったときは、その知らせ（コマンドの名前を含む）だけを出す
            Err(e) if format!("{e:#}").starts_with(&format!("「{name}」")) => {
                return self.toast(format!("{e:#}"))
            }
            Err(e) => return self.toast(format!("「{name}」を実行できません: {e:#}")),
        };
        if !done.success {
            return self.toast(format!("「{name}」が失敗しました: {}", done.error_line()));
        }
        match job.output {
            Output::None => self.toast(format!("「{name}」を実行しました")),
            Output::Notice => {
                let msg = done.stdout.trim();
                let msg = if msg.is_empty() {
                    format!("「{name}」を実行しました")
                } else {
                    let mut short: String = msg.chars().take(500).collect();
                    if short.len() < msg.len() {
                        short.push('…');
                    }
                    short
                };
                self.toast(msg);
            }
            Output::Replace | Output::Insert => {
                let Some(path) = job.path.as_deref() else {
                    return;
                };
                let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) else {
                    return self.toast(format!(
                        "ノートが閉じられたので「{name}」の結果を反映しませんでした"
                    ));
                };
                if tab.version != job.version {
                    return self.toast(format!(
                        "実行中にノートが変わったので「{name}」の結果を反映しませんでした"
                    ));
                }
                let (range, out) = if job.output == Output::Replace {
                    (
                        job.range.clone(),
                        usercmd::fit_output(&job.input, &done.stdout),
                    )
                } else {
                    let end = job.range.end;
                    (end..end, usercmd::fit_output("", &done.stdout))
                };
                let mut text = tab.text.clone();
                text.replace_range(range.clone(), &out);
                let end = range.start + out.len();
                replace_text_undoable(ctx, tab, text, range.start..end);
                // すぐ Ctrl+Z で戻せるよう、エディタにフォーカスを戻す
                tab.focus = true;
            }
        }
    }

    /// ユーザーコマンドの許可と、gitのコミットメッセージの入力。
    fn external_ui(&mut self, ctx: &egui::Context) {
        let Some(root) = self.vault.as_ref().map(|v| v.root().to_path_buf()) else {
            return;
        };
        if let Some((id, pending)) = self.plugin_trust.clone() {
            match self.plugins.find(&id).cloned() {
                None => self.plugin_trust = None,
                Some(p) => match crate::plugins::trust_ui(ctx, &p) {
                    Some(crate::plugins::TrustOutcome::Allow) => {
                        self.plugin_trust = None;
                        let key = crate::plugins::trust_key(&root, &p.id);
                        self.cfg.trusted_commands.insert(key, p.text.clone());
                        self.cfg.save();
                        // 許可を待っていたコードブロックを描き直す
                        for tab in &mut self.tabs {
                            tab.preview = None;
                        }
                        if let Some((pi, ci)) = pending {
                            self.run_plugin(pi, ci, ctx);
                        }
                    }
                    Some(crate::plugins::TrustOutcome::Cancel) => self.plugin_trust = None,
                    None => {}
                },
            }
        }
        if let Some((_, text)) = &self.trust_prompt {
            match external::trust_ui(ctx, &root, text) {
                Some(TrustOutcome::Allow) => {
                    // 見せた内容を許可し、その内容から読んだコマンドを実行する
                    if let Some((req, text)) = self.trust_prompt.take() {
                        let key = root.display().to_string();
                        self.cfg.trusted_commands.insert(key, text);
                        self.cfg.save();
                        self.jobs.push(external::Job::spawn(req, root.clone(), ctx));
                    }
                }
                Some(TrustOutcome::Cancel) => self.trust_prompt = None,
                None => {}
            }
        }
        let Some(message) = self.commit_message.as_mut() else {
            return;
        };
        let changes = self.git.changes;
        let mut commit = None;
        let modal = egui::Modal::new(egui::Id::unique("git-commit")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("gitにスナップショットをコミット");
            ui.label(match changes {
                Some(n) => format!("vault以下の{n}件の変更をコミットします。"),
                None => "vault以下の変更をすべてコミットします。".to_string(),
            });
            ui.add_space(4.0);
            let edit = TextEdit::singleline(message)
                .hint_text("コミットメッセージ")
                .desired_width(f32::INFINITY);
            let r = ui.add(edit);
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                commit = Some(true);
            } else {
                r.request_focus();
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("コミット").clicked() {
                    commit = Some(true);
                }
                if ui.button("キャンセル").clicked() {
                    commit = Some(false);
                }
            });
        });
        if commit.is_none() && modal.should_close() {
            commit = Some(false);
        }
        match commit {
            Some(true) => {
                let mut message = self.commit_message.take().unwrap_or_default();
                if message.trim().is_empty() {
                    message = external::snapshot_message();
                }
                self.git.commit(&root, message.trim().to_string(), ctx);
            }
            Some(false) => self.commit_message = None,
            None => {}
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

    /// vault 全体の置換を開く。`text` は検索の欄に入れておく文字
    fn open_replace_all(&mut self, text: String) {
        // 開いているノートの、まだ保存していない編集も対象にする
        self.save_all();
        self.replace_all = Some(ReplaceView::new(text));
    }

    fn replace_all_ui(&mut self, ctx: &egui::Context) {
        use replace_view::Outcome;
        let (Some(view), Some(vault)) = (self.replace_all.as_mut(), self.vault.as_mut()) else {
            return;
        };
        let colors = self.theme.colors(self.cfg.dark);
        let (undo, changes) = match view.show(ctx, vault, &colors) {
            None => return,
            Some(Outcome::Close) => {
                self.replace_all = None;
                return;
            }
            Some(Outcome::Open(path, line)) => {
                self.replace_all = None;
                self.open_note(&path, Some(line));
                return;
            }
            Some(Outcome::Write(changes)) => (false, changes),
            Some(Outcome::Undo(changes)) => (true, changes),
        };
        let (done, result) = robsidian_core::replace::write(vault, changes);
        let what = if undo {
            "元に戻しました"
        } else {
            "書き換えました"
        };
        let mut msg = vec![format!("{}件のノートを{what}", result.updated.len())];
        msg.extend(skipped_message(&result.skipped));
        let back = if undo {
            Vec::new()
        } else {
            done.into_iter().map(|c| c.reversed()).collect()
        };
        view.finished(msg.join("\n"), back);
        self.generation += 1;
        self.git.mark_stale();
        self.sync_tabs();
    }

    fn unused_ui(&mut self, ctx: &egui::Context) {
        let (Some(view), Some(vault)) = (self.unused.as_mut(), self.vault.as_ref()) else {
            return;
        };
        match view.show(ctx, vault) {
            None => {}
            Some(unused_view::Outcome::Close) => self.unused = None,
            Some(unused_view::Outcome::Open(path)) => self.open_external(&path),
            Some(unused_view::Outcome::Delete(paths)) => {
                self.unused = None;
                self.delete(&paths);
            }
        }
    }

    fn history_ui(&mut self, ctx: &egui::Context) {
        let Some(view) = self.history.as_mut() else {
            return;
        };
        let current = match self.tabs.iter().find(|t| t.path == view.path) {
            Some(tab) => tab.text.clone(),
            None => self
                .vault
                .as_ref()
                .and_then(|v| v.note(&view.path))
                .map_or_else(String::new, |n| n.text.clone()),
        };
        let colors = self.theme.colors(self.cfg.dark);
        let Some(outcome) = view.show(ctx, &current, &colors) else {
            return;
        };
        let path = view.path.clone();
        self.history = None;
        if let history_view::Outcome::Restore(text) = outcome {
            self.open_note(&path, None);
            if self.refuse_read_only(&path) {
                return;
            }
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
                // 通常の編集と同じ扱いにする（自動保存され、上書き前の内容は履歴に残る）
                tab.set_text(text);
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
                self.toast("履歴の版に戻しました");
            }
        }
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

    /// クリップボードの画像を添付フォルダにPNGで保存し、カーソル位置に埋め込む。
    fn paste_image(&mut self, image: &egui::ColorImage) {
        let Some(path) = self.current().map(|t| t.path.clone()) else {
            return;
        };
        if self.refuse_read_only(&path) {
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let [w, h] = image.size;
        let rgba: Vec<u8> = image
            .pixels
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        let mut png = Vec::new();
        let encoded = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .map(|img| img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png));
        if !matches!(encoded, Some(Ok(()))) {
            self.toast("画像を変換できませんでした");
            return;
        }
        let name = format!(
            "Pasted image {}.png",
            chrono::Local::now().format("%Y%m%d%H%M%S")
        );
        let rel = vault.attachment_path(&path, &name);
        if let Err(e) = vault.write_file(&rel, &png) {
            self.toast(format!("画像を保存できません: {e:#}"));
            return;
        }
        self.generation += 1;
        let link = embed_link(vault, &rel, &path);
        self.insert_at_cursor(&link);
    }

    /// 録音を止めて添付フォルダに WAV で保存し、録音を始めたノートに埋め込む。
    fn finish_recording(&mut self, rec: crate::recorder::Recorder) {
        let note = rec.note.clone();
        let bytes = match rec.finish() {
            Ok(b) => b,
            Err(e) => {
                self.toast(format!("録音を保存できません: {e:#}"));
                return;
            }
        };
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let name = format!(
            "Recording {}.wav",
            chrono::Local::now().format("%Y%m%d%H%M%S")
        );
        let rel = vault.attachment_path(&note, &name);
        if let Err(e) = vault.write_file(&rel, &bytes) {
            self.toast(format!("録音を保存できません: {e:#}"));
            return;
        }
        self.generation += 1;
        let shown = if vault.resolve_file(file_name(&rel), &note) == Some(rel.as_str()) {
            file_name(&rel).to_string()
        } else {
            rel.clone()
        };
        // 別のノートに移っていたら、録音を始めたノートに戻ってから埋め込む
        if self.current().map(|t| t.path.as_str()) != Some(note.as_str()) {
            self.open_note(&note, None);
        }
        if self
            .current()
            .is_some_and(|t| t.path == note && t.encoding.is_none())
        {
            self.insert_at_cursor(&format!("![[{shown}]]"));
        } else {
            self.toast(format!("録音を保存しました: {rel}"));
        }
    }

    /// 未リンクの言及を `[[リンク]]` に書き換える。開いているタブはタブの本文を、
    /// そうでなければファイルを書き換える。後ろの言及から順に処理するので範囲はずれない。
    fn link_mentions(&mut self, mentions: &[Mention], target: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut sorted: Vec<&Mention> = mentions.iter().collect();
        sorted.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then(b.range.start.cmp(&a.range.start))
        });
        let (mut done, mut skipped) = (0, 0);
        for m in sorted {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == m.source) {
                if tab.encoding.is_some() {
                    skipped += 1;
                    continue;
                }
                match vault.link_mention_text(&tab.text, m, target) {
                    Some(new) => {
                        tab.set_text(new);
                        tab.dirty = true;
                        tab.edited_at = Some(Instant::now());
                        done += 1;
                    }
                    None => skipped += 1,
                }
                continue;
            }
            let Some(text) = vault.note(&m.source).map(|n| n.text.clone()) else {
                skipped += 1;
                continue;
            };
            match vault.link_mention_text(&text, m, target) {
                Some(new) => match vault.write_note(&m.source, &new) {
                    Ok(()) => done += 1,
                    Err(_) => skipped += 1,
                },
                None => skipped += 1,
            }
        }
        // 開いているタブの変更もすぐ保存して、索引（バックリンク）に反映する
        self.save_all();
        self.generation += 1;
        self.toast(if skipped == 0 {
            format!("{done}件をリンクにしました")
        } else {
            format!("{done}件をリンクにしました（本文が変わっていた・書き込めない{skipped}件は飛ばしました）")
        });
    }

    /// 検索の一致を、必要なら数え直す。
    fn refresh_find(&mut self) {
        let (Some(bar), Some(tab)) = (self.find.as_mut(), self.tabs.get(self.active)) else {
            return;
        };
        let key = (tab.path.clone(), tab.version, bar.query.clone());
        if bar.key.as_ref() == Some(&key) {
            return;
        }
        let query_changed = bar
            .key
            .as_ref()
            .is_none_or(|k| k.0 != key.0 || k.2 != key.2);
        match bar.query.find_all(&tab.text) {
            Ok(m) => {
                bar.matches = m;
                bar.error = None;
            }
            Err(e) => {
                bar.matches.clear();
                bar.error = Some(e);
            }
        }
        bar.current = if query_changed {
            find::next_from(
                &bar.matches,
                tab.cursor.saturating_sub(bar.query.text.len()),
            )
        } else {
            bar.current
                .filter(|&i| i < bar.matches.len())
                .or(find::next_from(&bar.matches, tab.cursor))
        };
        bar.key = Some(key);
    }

    /// 次（または前）の一致を選ぶ。
    fn find_step(&mut self, forward: bool) {
        self.refresh_find();
        let Some(bar) = self.find.as_mut() else {
            return;
        };
        let n = bar.matches.len();
        if n == 0 {
            return;
        }
        let i = match bar.current {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None => 0,
        };
        bar.current = Some(i);
        let range = bar.matches[i].clone();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.select = Some(range);
        }
    }

    fn replace_current(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.current().map(|t| t.path.clone()) {
            if self.refuse_read_only(&path) {
                return;
            }
        }
        self.refresh_find();
        let (Some(bar), Some(tab)) = (self.find.as_mut(), self.tabs.get_mut(self.active)) else {
            return;
        };
        let Some(range) = bar.current.and_then(|i| bar.matches.get(i).cloned()) else {
            return;
        };
        let with = bar
            .query
            .replacement_for(&tab.text, range.clone(), &bar.replace);
        let mut text = tab.text.clone();
        text.replace_range(range.clone(), &with);
        let end = range.start + with.len();
        replace_text_undoable(ctx, tab, text, range.start..end);
        // 置き換えた直後から次の一致を探す
        bar.key = None;
        tab.cursor = end;
        let after = end;
        self.refresh_find();
        if let Some(bar) = self.find.as_mut() {
            bar.current = find::next_from(&bar.matches, after);
            if let (Some(i), Some(tab)) = (bar.current, self.tabs.get_mut(self.active)) {
                tab.select = Some(bar.matches[i].clone());
            }
        }
    }

    fn replace_all(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.current().map(|t| t.path.clone()) {
            if self.refuse_read_only(&path) {
                return;
            }
        }
        let (Some(bar), Some(tab)) = (self.find.as_mut(), self.tabs.get_mut(self.active)) else {
            return;
        };
        match bar.query.replace_all(&tab.text, &bar.replace) {
            Ok((_, 0)) => {}
            Ok((text, n)) => {
                let cursor = tab.cursor.min(text.len());
                let cursor = (0..=cursor)
                    .rev()
                    .find(|&c| text.is_char_boundary(c))
                    .unwrap_or(0);
                replace_text_undoable(ctx, tab, text, cursor..cursor);
                bar.key = None;
                self.toast(format!("{n}件置き換えました（Ctrl+Zで戻せます）"));
            }
            Err(e) => bar.error = Some(e),
        }
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        if self.find.is_none() {
            return;
        }
        self.refresh_find();
        let ctx = ui.ctx().clone();
        let Some(bar) = self.find.as_mut() else {
            return;
        };
        let mut step = None;
        let (mut close, mut replace_one, mut replace_all) = (false, false, false);
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let query = ui.add(
                        TextEdit::singleline(&mut bar.query.text)
                            .id(egui::Id::unique("find-query"))
                            .hint_text("ノート内を検索")
                            .desired_width(240.0),
                    );
                    if std::mem::take(&mut bar.focus) {
                        query.request_focus();
                        // 入力済みの語は全選択して、そのまま打ち直せるようにする
                        if let Some(mut state) = TextEdit::load_state(&ctx, query.id) {
                            state
                                .cursor
                                .set_char_range(Some(CCursorRange::select_all_str(
                                    &bar.query.text,
                                )));
                            state.store(&ctx, query.id);
                        }
                    }
                    // Enterで次、Shift+Enterで前。検索欄からフォーカスは外さない
                    if query.lost_focus() {
                        let (enter, shift, esc) = ui.input(|i| {
                            (
                                i.key_pressed(Key::Enter),
                                i.modifiers.shift,
                                i.key_pressed(Key::Escape),
                            )
                        });
                        if enter {
                            step = Some(!shift);
                            query.request_focus();
                        }
                        if esc {
                            close = true;
                        }
                    }
                    ui.toggle_value(&mut bar.query.case, "Aa")
                        .on_hover_text("大文字と小文字を区別");
                    ui.toggle_value(&mut bar.query.regex, ".*")
                        .on_hover_text("正規表現（置換で $1 などが使える）");
                    match (&bar.error, bar.matches.len(), bar.current) {
                        (Some(_), _, _) => {
                            ui.colored_label(ui.visuals().error_fg_color, "正規表現の誤り")
                                .on_hover_text(bar.error.clone().unwrap_or_default());
                        }
                        (None, 0, _) if !bar.query.text.is_empty() => {
                            ui.weak("見つかりません");
                        }
                        (None, 0, _) => {}
                        (None, n, Some(i)) => {
                            ui.weak(format!("{}/{n}", i + 1));
                        }
                        (None, n, None) => {
                            ui.weak(format!("{n}件"));
                        }
                    }
                    if ui
                        .small_button("↑")
                        .on_hover_text("前 (Shift+Enter / Shift+F3)")
                        .clicked()
                    {
                        step = Some(false);
                    }
                    if ui
                        .small_button("↓")
                        .on_hover_text("次 (Enter / F3)")
                        .clicked()
                    {
                        step = Some(true);
                    }
                    ui.toggle_value(&mut bar.show_replace, "置換")
                        .on_hover_text("Ctrl+H");
                    if ui.small_button("×").on_hover_text("閉じる (Esc)").clicked() {
                        close = true;
                    }
                });
                if bar.show_replace {
                    ui.horizontal(|ui| {
                        let field = ui.add(
                            TextEdit::singleline(&mut bar.replace)
                                .hint_text("置換後の文字列")
                                .desired_width(240.0),
                        );
                        if std::mem::take(&mut bar.focus_replace) {
                            field.request_focus();
                        }
                        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            replace_one = true;
                            field.request_focus();
                        }
                        replace_one |= ui.button("置換").clicked();
                        replace_all |= ui.button("すべて置換").clicked();
                    });
                }
            });
        ui.separator();
        // ボタンを押した後など、どこにもフォーカスが無いときのEscでも閉じる
        if ctx.input(|i| i.key_pressed(Key::Escape)) && ctx.memory(|m| m.focused().is_none()) {
            close = true;
        }
        if close {
            self.last_find = self
                .find
                .take()
                .map(|f| f.query)
                .filter(|q| !q.text.is_empty());
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.focus = true;
            }
            return;
        }
        if replace_one {
            self.replace_current(&ctx);
        }
        if replace_all {
            self.replace_all(&ctx);
        }
        if let Some(forward) = step {
            self.find_step(forward);
        }
    }

    fn settings_ui(&mut self, ctx: &egui::Context) {
        let Some(view) = self.settings.as_mut() else {
            return;
        };
        let note = self.tabs.get(self.active).map(|t| t.path.as_str());
        let before = self.cfg.history_limits();
        let features_before = self.cfg.features;
        let out = view.show(
            ctx,
            &mut self.cfg,
            self.vault.as_ref(),
            note,
            self.font_in_use.as_deref(),
            &self.plugins,
        );
        if let Some(id) = &out.trust_plugin {
            self.plugin_trust = Some((id.clone(), None));
        }
        if out.font {
            let path =
                (!self.cfg.font_path.is_empty()).then(|| std::path::Path::new(&self.cfg.font_path));
            self.font_in_use = fonts::install(ctx, path).map(|p| p.display().to_string());
            if !self.cfg.font_path.is_empty()
                && self.font_in_use.as_deref() != Some(self.cfg.font_path.as_str())
            {
                self.toast(
                    "指定したフォントを読み込めませんでした（自動で探したフォントを使います）",
                );
            }
        }
        if self.cfg.features != features_before {
            self.apply_features();
        }
        if self.cfg.history_limits() != before {
            if let Some(vault) = self.vault.as_mut() {
                vault.history_limits = self.cfg.history_limits();
            }
        }
        if out.close {
            self.settings = None;
            self.cfg.save();
        }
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

    /// タスクの完了状態を切り替える。開いているタブは未保存の編集ごと書き換え、
    /// そうでなければファイルを書き換える。行がずれていたら、同じ本文のタスクを探す。
    fn toggle_task(&mut self, path: &str, line: usize, text: &str, ctx: &egui::Context) {
        use robsidian_core::task;
        let find_line = |body: &str| -> Option<usize> {
            let same = |n: usize| {
                body.lines()
                    .nth(n)
                    .and_then(task::task_in_line)
                    .is_some_and(|(_, _, b)| task::meta(b).text == text)
            };
            if same(line) {
                return Some(line);
            }
            (0..body.lines().count()).find(|&n| same(n))
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
            let toggled = find_line(&tab.text).and_then(|n| task::toggle(&tab.text, n));
            match toggled {
                Some(new) => {
                    let cursor = tab.cursor.min(new.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| new.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ctx, tab, new, cursor..cursor);
                    self.save_all();
                }
                None => {
                    self.toast("タスクが見つかりませんでした（内容が変わった可能性があります）")
                }
            }
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let Some(body) = vault.note(path).map(|n| n.text.clone()) else {
            return;
        };
        match find_line(&body).and_then(|n| task::toggle(&body, n)) {
            Some(new) => match vault.write_note(path, &new) {
                Ok(()) => self.generation += 1,
                Err(e) => self.toast(format!("保存できません: {e:#}")),
            },
            None => self.toast("タスクが見つかりませんでした（内容が変わった可能性があります）"),
        }
    }

    fn vim_command(&mut self, cmd: vim::Cmd, ctx: &egui::Context) {
        match cmd {
            vim::Cmd::Save => self.save_tab(self.active),
            vim::Cmd::Fold(op) => self.run(Command::Fold(op), ctx),
            vim::Cmd::Close => self.close_tab(self.active),
            vim::Cmd::SaveClose => {
                self.save_tab(self.active);
                self.close_tab(self.active);
            }
            vim::Cmd::OpenFind(_) => self.run(Command::Find, ctx),
            vim::Cmd::FindNext | vim::Cmd::FindPrev => {
                if self.find.is_none() {
                    let Some(query) = self.last_find.clone() else {
                        return;
                    };
                    self.open_find_with(query, false);
                }
                self.find_step(cmd == vim::Cmd::FindNext);
            }
            vim::Cmd::SearchWord(word, forward) => {
                let query = find::Query {
                    text: word,
                    case: true,
                    regex: false,
                };
                self.open_find_with(query, false);
                self.find_step(forward);
            }
            vim::Cmd::ClearSearch => {
                self.last_find = self.find.take().map(|f| f.query);
            }
            vim::Cmd::Undo(_) | vim::Cmd::Redo(_) => {}
            vim::Cmd::Unknown(c) => self.toast(format!("未対応のコマンド: :{c}")),
            vim::Cmd::Message(m) => self.toast(m),
        }
    }

    /// 検索バーを、指定した検索条件で開く（`focus` が false ならエディタにフォーカスを残す）。
    fn open_find_with(&mut self, query: find::Query, focus: bool) {
        self.find = Some(FindBar {
            query,
            replace: String::new(),
            show_replace: false,
            focus,
            focus_replace: false,
            key: None,
            matches: Vec::new(),
            current: None,
            error: None,
        });
    }

    /// すべてのノートでプロパティの名前を変える。開いているノートはタブを書き換え（Ctrl+Z で戻せる）、
    /// ほかのノートは Vault を通して書く
    fn rename_property(&mut self, old: &str, new: &str, ctx: &egui::Context) {
        let mut done = 0;
        let mut failed: Vec<(String, String)> = Vec::new();
        for tab in &mut self.tabs {
            let has = robsidian_core::props::read(&tab.text)
                .is_some_and(|ps| ps.iter().any(|p| p.key == old));
            if !has {
                continue;
            }
            if tab.encoding.is_some() {
                failed.push((tab.path.clone(), READ_ONLY.to_string()));
                continue;
            }
            match robsidian_core::props::rename(&tab.text, old, new) {
                Ok(text) => {
                    let cursor = tab.cursor.min(text.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| text.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ctx, tab, text, cursor..cursor);
                    done += 1;
                }
                Err(why) => failed.push((tab.path.clone(), why)),
            }
        }
        let open: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.rename_property(old, new, &|p: &str| open.iter().any(|o| o == p)) {
            Ok(r) => {
                done += r.updated.len();
                failed.extend(r.skipped);
            }
            Err(e) => return self.toast(format!("名前を変えられません: {e:#}")),
        }
        self.generation += 1;
        self.props_panel.forget_types();
        let mut msg = format!("プロパティ「{old}」を「{new}」に変えました（{done}ノート）");
        if !failed.is_empty() {
            let names: Vec<String> = failed
                .iter()
                .take(3)
                .map(|(p, why)| format!("{p}: {why}"))
                .collect();
            msg.push_str(&format!(
                "。{}ノートは変えられませんでした（{}{}）",
                failed.len(),
                names.join("、"),
                if failed.len() > 3 { "…" } else { "" }
            ));
        }
        self.toast(msg);
    }

    /// ペインの並びを、開いているタブとアクティブなタブに合わせる（毎回の描画の前）
    fn sync_panes(&mut self) {
        let open: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        let active = self.tabs.get(self.active).map(|t| t.path.clone());
        self.panes.sync(&open, active.as_deref());
        // もう出していないペインの組版を捨てる
        for tab in &mut self.tabs {
            let (panes, path) = (&self.panes, &tab.path);
            tab.layouts.retain(|&id, _| panes.contains(id, path));
        }
    }

    /// そのペインに移る（表示中のタブをアクティブにする）
    fn focus_pane(&mut self, id: usize) {
        let Some(path) = self.panes.current(id).map(str::to_string) else {
            return;
        };
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            self.tabs[i].focus = true;
            self.panes.focused = id;
            self.completion = None;
            self.show_graph = false;
        }
    }

    /// フォーカスのあるペインを分ける。新しいペインには同じノートを出す
    fn split_pane(&mut self, dir: crate::panes::Dir) {
        let Some(current) = self.current().map(|t| t.path.clone()) else {
            self.toast("ノートを開いてから分割してください");
            return;
        };
        // Obsidian と同じく、新しいペインにも同じノートを出す（それぞれ別の場所を見たり書いたりできる）
        let path = current;
        let id = self.panes.split(dir, &path);
        self.focus_pane(id);
    }

    /// ペインを閉じる（タブは隣のペインに移す）
    fn close_pane(&mut self, id: usize) {
        if !self.panes.is_split() {
            return;
        }
        self.panes.close(id);
        let to = self.panes.focused;
        self.focus_pane(to);
    }

    /// タブの並び。ドラッグで並べ替えたり、ほかのペインへ移したりできる
    fn tab_bar(&mut self, ui: &mut egui::Ui, pane: usize, actions: &mut Vec<Action>) {
        let paths = self.panes.tabs(pane).to_vec();
        let current = self.panes.current(pane).map(str::to_string);
        let focused = pane == self.panes.focused;
        let accent = ui.visuals().selection.stroke.color;
        for path in &paths {
            let Some(i) = self.tabs.iter().position(|t| &t.path == path) else {
                continue;
            };
            let tab = &self.tabs[i];
            let selected = current.as_ref() == Some(path) && !(focused && self.show_graph);
            let mark = if tab.dirty { " ●" } else { "" };
            let pinned = self.panes.pinned.contains(path);
            let pin = if pinned { "📌 " } else { "" };
            let title = format!("{pin}{}{mark}", tab.title());
            let drag = ui.dnd_drag_source(
                egui::Id::unique(("tab-drag", path, pane)),
                TabDrag(path.clone(), pane),
                |ui| {
                    let text = if selected && !focused {
                        RichText::new(title).weak()
                    } else {
                        RichText::new(title)
                    };
                    ui.selectable_label(selected, text).on_hover_text(path)
                },
            );
            let label = drag.inner;
            // ほかのタブをこのタブの上に落としたら、その前に移す
            if let Some(dragged) = drag.response.dnd_hover_payload::<TabDrag>() {
                if dragged.0 != *path {
                    let r = drag.response.rect;
                    ui.painter()
                        .vline(r.left() - 2.0, r.y_range(), egui::Stroke::new(2.0, accent));
                }
            }
            if let Some(dragged) = drag.response.dnd_release_payload::<TabDrag>() {
                actions.push(Action::MoveTab(
                    dragged.0.clone(),
                    dragged.1,
                    pane,
                    Some(path.clone()),
                ));
            }
            if label.clicked() {
                actions.push(Action::ActivateIn(pane, i));
            }
            if label.middle_clicked() {
                actions.push(Action::CloseIn(pane, i));
            }
            label.context_menu(|ui| {
                if !pinned && ui.button("閉じる").clicked() {
                    actions.push(Action::CloseIn(pane, i));
                }
                if ui.button("ほかのタブを閉じる").clicked() {
                    actions.push(Action::CloseOthers(pane, path.clone()));
                }
                let name = if pinned { "固定を外す" } else { "固定" };
                if ui.button(name).clicked() {
                    actions.push(Action::TogglePin(path.clone()));
                }
                if self.cfg.features.bookmarks && ui.button("ブックマークに追加 / 解除").clicked()
                {
                    actions.push(Action::ToggleBookmark(tab.path.clone()));
                }
                if self.cfg.features.file_recovery && ui.button("履歴…").clicked() {
                    actions.push(Action::History(tab.path.clone()));
                }
                if ui.button("改名/移動…").clicked() {
                    let d = Dialog::Rename {
                        path: tab.path.clone(),
                        new: tab.path.clone(),
                    };
                    actions.push(Action::Dialog(d));
                }
            });
            if selected
                && !pinned
                && ui
                    .small_button("×")
                    .on_hover_text("閉じる (Ctrl+W)")
                    .clicked()
            {
                actions.push(Action::CloseIn(pane, i));
            }
        }
        // 並びの後ろに落としたら、このペインの最後に移す
        let rest = ui.available_size_before_wrap();
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(rest.x.max(8.0), ui.spacing().interact_size.y),
            egui::Sense::hover(),
        );
        if resp.dnd_hover_payload::<TabDrag>().is_some() {
            ui.painter().vline(
                rect.left() + 2.0,
                rect.y_range(),
                egui::Stroke::new(2.0, accent),
            );
        }
        if let Some(dragged) = resp.dnd_release_payload::<TabDrag>() {
            actions.push(Action::MoveTab(dragged.0.clone(), dragged.1, pane, None));
        }
    }

    /// 分割の木を描く。`path` は木の中の位置（仕切りの大きさを変えるのに使う）
    fn node_ui(
        &mut self,
        ui: &mut egui::Ui,
        node: &crate::panes::Node,
        path: Vec<usize>,
        actions: &mut Vec<Action>,
    ) {
        use crate::panes::{Dir, Node};
        let Node::Split {
            dir,
            children,
            sizes,
        } = node
        else {
            if let Node::Pane(id) = node {
                self.pane_ui(ui, *id, actions);
            }
            return;
        };
        let rect = ui.available_rect_before_wrap();
        let gap = 8.0;
        let n = children.len();
        let row = *dir == Dir::Row;
        let total = if row { rect.width() } else { rect.height() } - gap * (n - 1) as f32;
        let mut at = if row { rect.left() } else { rect.top() };
        let span = |a: f32, b: f32| {
            if row {
                egui::Rect::from_min_max(egui::pos2(a, rect.top()), egui::pos2(b, rect.bottom()))
            } else {
                egui::Rect::from_min_max(egui::pos2(rect.left(), a), egui::pos2(rect.right(), b))
            }
        };
        for (i, child) in children.iter().enumerate() {
            let len = (total * sizes.get(i).copied().unwrap_or(1.0 / n as f32)).max(40.0);
            let child_rect = span(at, at + len);
            let mut child_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(child_rect)
                    .layout(Layout::top_down(Align::Min))
                    .id_salt(("pane-node", path.clone(), i)),
            );
            child_ui.set_clip_rect(child_rect.intersect(ui.clip_rect()));
            let mut child_path = path.clone();
            child_path.push(i);
            self.node_ui(&mut child_ui, child, child_path, actions);
            at += len;
            if i + 1 < n {
                // 仕切り。ドラッグで両側の大きさを変える
                let sep = span(at, at + gap);
                let id = egui::Id::unique(("pane-sep", path.clone(), i));
                let resp = ui.interact(sep, id, egui::Sense::drag());
                let hot = resp.hovered() || resp.dragged();
                if hot {
                    ui.ctx().set_cursor_icon(if row {
                        egui::CursorIcon::ResizeHorizontal
                    } else {
                        egui::CursorIcon::ResizeVertical
                    });
                }
                let stroke = if hot {
                    egui::Stroke::new(2.0, ui.visuals().selection.stroke.color)
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke
                };
                let mid = at + gap / 2.0;
                if row {
                    ui.painter().vline(mid, sep.y_range(), stroke);
                } else {
                    ui.painter().hline(sep.x_range(), mid, stroke);
                }
                if resp.dragged() && total > 0.0 {
                    let d = if row {
                        resp.drag_delta().x
                    } else {
                        resp.drag_delta().y
                    };
                    self.panes.resize(&path, i, d / total);
                }
                at += gap;
            }
        }
        ui.allocate_rect(rect, egui::Sense::hover());
    }

    /// 1つのペイン（タブの並びと本文）を描く
    fn pane_ui(&mut self, ui: &mut egui::Ui, id: usize, actions: &mut Vec<Action>) {
        let focused = id == self.panes.focused;
        let Some(idx) = self
            .panes
            .current(id)
            .and_then(|p| self.tabs.iter().position(|t| t.path == p))
        else {
            return;
        };
        let rect = ui.max_rect();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button("×")
                    .on_hover_text("このペインを閉じる")
                    .clicked()
                {
                    actions.push(Action::ClosePane(id));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ScrollArea::horizontal()
                        .id_salt(("pane-tabs", id))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| self.tab_bar(ui, id, actions));
                        });
                });
            });
        });
        // フォーカスのあるペインは、上に色の線を引く
        if focused {
            let top = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 2.0));
            ui.painter()
                .rect_filled(top, 0.0, ui.visuals().selection.stroke.color);
        }
        ui.separator();
        // フォーカスの無いペインのエディタが、フォーカスやカーソルの指定を取らないようにする
        // （同じノートをフォーカスのあるペインにも出しているとき、そちらに残す）
        let stash = (!focused).then(|| {
            let t = &mut self.tabs[idx];
            (
                std::mem::take(&mut t.focus),
                t.place_cursor.take(),
                t.select.take(),
                t.jump.take(),
            )
        });
        let saved = self.active;
        let saved_pane = set_pane(id);
        self.active = idx;
        let body = ui.available_rect_before_wrap();
        self.view_ui(ui, actions);
        self.active = saved;
        set_pane(saved_pane);
        if let Some((focus, place, select, jump)) = stash {
            let t = &mut self.tabs[idx];
            t.focus |= focus;
            t.place_cursor = t.place_cursor.or(place);
            t.select = t.select.take().or(select);
            t.jump = t.jump.or(jump);
        }
        self.drop_zone(ui, body, id, actions);
        // フォーカスの無いペインの中を押したら、そちらに移る
        if !focused && ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect) {
            self.pane_clicked = Some(id);
        }
    }

    /// 現在のタブ（`active`）を、表示モードに合わせて描く。
    fn view_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        match self.cfg.view_mode {
            ViewMode::Live => self.editor_ui(ui, actions, true),
            ViewMode::Edit => self.editor_ui(ui, actions, false),
            ViewMode::Preview => self.preview_ui(ui, actions),
            ViewMode::Split => {
                ui.columns(2, |cols| {
                    self.editor_ui(&mut cols[0], actions, false);
                    self.preview_ui(&mut cols[1], actions);
                });
            }
        }
    }

    /// そのペインのタブを閉じる。同じノートをほかのペインにも出していれば、このペインから除くだけ
    /// その日のデイリーノートを（無ければ作って）開く
    fn open_daily(&mut self, date: chrono::NaiveDate) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.daily_on(date) {
            Ok(path) => {
                self.generation += 1;
                self.open_note(&path, None);
            }
            Err(e) => self.toast(format!("デイリーノートを作成できません: {e:#}")),
        }
    }

    /// vault 全体でタグを改名する（子タグも）
    fn rename_tag(&mut self, old: &str, new: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.rename_tag(old, new) {
            Ok(done) => {
                self.generation += 1;
                self.sync_tabs();
                let mut msg = vec![format!(
                    "{}件のノートのタグを変えました",
                    done.updated.len()
                )];
                msg.extend(skipped_message(&done.skipped));
                self.toast(msg.join("\n"));
            }
            Err(e) => self.toast(format!("タグを改名できません: {e:#}")),
        }
    }

    /// 固定したタブは閉じない
    fn refuse_pinned(&mut self, path: &str) -> bool {
        let pinned = self.panes.pinned.contains(path);
        if pinned {
            self.toast("固定したタブです。閉じるには、タブの右クリックで固定を外してください");
        }
        pinned
    }

    /// 閉じるタブを、開き直せるように覚える
    fn remember_closed(&mut self, pane: usize, path: &str) {
        const KEEP: usize = 20;
        let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
            return;
        };
        let index = self.panes.tabs(pane).iter().position(|t| t == path);
        self.closed.push(ClosedTab {
            path: path.to_string(),
            pane,
            index: index.unwrap_or(usize::MAX),
            cursor: tab.cursor,
        });
        if self.closed.len() > KEEP {
            self.closed.remove(0);
        }
    }

    /// 最後に閉じたタブを、元のペインとカーソルの位置で開き直す
    fn reopen_tab(&mut self) {
        while let Some(closed) = self.closed.pop() {
            let path = &closed.path;
            let exists = self.vault.as_ref().is_some_and(|v| v.note(path).is_some());
            // 元のペインを閉じていたら、いまのペインで開く
            let pane = if self.panes.panes.contains_key(&closed.pane) {
                closed.pane
            } else {
                self.panes.focused
            };
            // その後で消したものと、もう開いているものは飛ばす
            if !exists || self.panes.contains(pane, path) {
                continue;
            }
            self.panes.insert(pane, closed.index, path);
            self.panes.focused = pane;
            self.open_note(path, None);
            let tab = &mut self.tabs[self.active];
            tab.place_cursor = Some(closed.cursor.min(tab.text.len()));
            return;
        }
        self.toast("開き直せるタブはありません");
    }

    /// `path` のほかのタブを、そのペインから閉じる（固定したものは残す）
    fn close_others(&mut self, pane: usize, path: &str) {
        let others: Vec<String> = self
            .panes
            .tabs(pane)
            .iter()
            .filter(|p| *p != path && !self.panes.pinned.contains(*p))
            .cloned()
            .collect();
        for other in others {
            if let Some(i) = self.tabs.iter().position(|t| t.path == other) {
                self.close_in(pane, i);
            }
        }
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            self.panes.focused = pane;
        }
    }

    fn close_in(&mut self, pane: usize, idx: usize) {
        let Some(path) = self.tabs.get(idx).map(|t| t.path.clone()) else {
            return;
        };
        if self.refuse_pinned(&path) {
            return;
        }
        self.remember_closed(pane, &path);
        if self.panes.count(&path) <= 1 {
            return self.close_tab(idx);
        }
        let next = self.panes.cycle(pane, &path, true).filter(|p| *p != path);
        self.panes.remove_from(pane, &path);
        // このペインの次のタブ（無ければ、残っているペイン）を表示する
        let to = if self.panes.panes.contains_key(&pane) {
            pane
        } else {
            self.panes.focused
        };
        match next.and_then(|p| self.tabs.iter().position(|t| t.path == p)) {
            Some(i) if to == pane => {
                self.active = i;
                self.panes.focused = pane;
            }
            _ => self.focus_pane(to),
        }
        self.completion = None;
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        // アクティブなタブを閉じたら、同じペインの次のタブに移る
        let path = self.tabs[idx].path.clone();
        let next = (idx == self.active)
            .then(|| {
                self.panes
                    .cycle(self.panes.focused, &path, true)
                    .filter(|p| *p != path)
            })
            .flatten();
        self.save_tab(idx);
        self.tabs.remove(idx);
        match next.and_then(|p| self.tabs.iter().position(|t| t.path == p)) {
            Some(i) => self.active = i,
            None => {
                if self.active > idx || self.active >= self.tabs.len() {
                    self.active = self.active.saturating_sub(1);
                }
            }
        }
        self.completion = None;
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
            Action::FollowLink { target, from } => self.follow_link(&target, &from),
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
            for &(cmd, _, shortcut) in COMMANDS {
                if !cmd.enabled(&self.cfg.features) {
                    continue;
                }
                // Ctrl+D（半画面移動）と Ctrl+O（ジャンプリスト）はエディタに渡す
                if vim_normal && matches!(cmd, Command::Daily | Command::OpenVault) {
                    continue;
                }
                if let Some((mods, key)) = shortcut {
                    if input.consume_shortcut(&KeyboardShortcut::new(mods, key)) {
                        actions.push(Action::Run(cmd));
                    }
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

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let mut git_cmd = None;
        if let Some(p) = self.player.take_if(|p| p.finished()) {
            if let Some(e) = p.error() {
                self.toast(format!("再生できません: {e}"));
            }
        }
        let mut stop_audio = false;
        ui.horizontal(|ui| {
            // リボンを出していないときは、左端に設定を開く歯車（コマンドパレットをオフにしても開けるように）
            if (self.vault.is_none() || !self.cfg.show_ribbon)
                && crate::ribbon::button(ui, crate::ribbon::Icon::Gear, 20.0, None)
                    .on_hover_text("設定 (Ctrl+,)")
                    .clicked()
            {
                git_cmd = Some(Command::Settings);
            }
            if let Some(vault) = &self.vault {
                let name = vault
                    .root()
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned());
                ui.weak(format!(
                    "{} ・ {}ノート",
                    name.unwrap_or_default(),
                    vault.note_count()
                ));
            }
            if self.cfg.vim {
                let label = match &self.vim.cmdline {
                    _ if self.vim.prompt().is_some() => self.vim.prompt().unwrap_or_default(),
                    Some(line) => format!("{}{line}", self.vim.cmdline_prefix()),
                    None => {
                        let mut rec = self
                            .vim
                            .recording()
                            .map(|r| format!(" 記録中 @{r}"))
                            .unwrap_or_default();
                        if self.vim.selection_count() > 1 {
                            rec.push_str(&format!(" {}か所", self.vim.selection_count()));
                        }
                        format!("-- {} --{rec} {}", self.vim.mode_label(), self.vim.pending())
                    }
                };
                ui.label(RichText::new(label).monospace().strong());
            }
            if self.git.repo {
                let label = match self.git.changes {
                    _ if self.git.busy().is_some() => {
                        format!("git: {}", self.git.busy().unwrap_or_default())
                    }
                    Some(0) => "git: 変更なし".to_string(),
                    Some(n) => format!("git: {n}件の変更"),
                    None => "git".to_string(),
                };
                let button = egui::Button::new(RichText::new(label).weak()).frame(false);
                if ui
                    .add(button)
                    .on_hover_text("クリックでスナップショットをコミット")
                    .clicked()
                {
                    git_cmd = Some(Command::GitCommit);
                }
                // リモートとの差。クリックで送る / 取り込む
                if let Some(up) = self.git.upstream {
                    let ahead = egui::Button::new(RichText::new(format!("↑{}", up.ahead)).weak())
                        .frame(false);
                    if ui
                        .add(ahead)
                        .on_hover_text("リモートに無いコミットの数。クリックで送る（push）")
                        .clicked()
                    {
                        git_cmd = Some(Command::GitPush);
                    }
                    let behind = egui::Button::new(RichText::new(format!("↓{}", up.behind)).weak())
                        .frame(false);
                    if ui
                        .add(behind)
                        .on_hover_text("リモートにあって手元に無いコミットの数（最後に取り込んだ時点）。クリックで取り込む（pull）")
                        .clicked()
                    {
                        git_cmd = Some(Command::GitPull);
                    }
                }
            }
            for job in &self.jobs {
                let label = RichText::new(format!("「{}」を実行中…", job.name)).weak();
                if ui
                    .add(egui::Button::new(label).frame(false))
                    .on_hover_text("クリックで止める（commands.toml の timeout の秒数を過ぎても止まる）")
                    .clicked()
                {
                    job.stop();
                }
            }
            for name in self.plugins.running() {
                ui.weak(format!("プラグイン「{name}」を実行中…"));
            }
            if let Some(p) = &self.player {
                let label = format!("▶ {}  {}", file_name(&p.path), p.progress_label());
                if ui
                    .add(egui::Button::new(RichText::new(label).weak()).frame(false))
                    .on_hover_text("クリックで止める")
                    .clicked()
                {
                    stop_audio = true;
                }
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            if let Some(err) = self.recorder.as_ref().and_then(|r| r.error()) {
                // マイクが外されたなど。そこまでの録音を保存する
                git_cmd = Some(Command::Record);
                self.toast(format!("録音が中断されました: {err}"));
            }
            if let Some(rec) = &self.recorder {
                let secs = rec.elapsed().as_secs();
                let label = RichText::new(format!("● 録音中 {}:{:02}", secs / 60, secs % 60))
                    .color(egui::Color32::from_rgb(0xe9, 0x3e, 0x3e));
                if ui
                    .add(egui::Button::new(label).frame(false))
                    .on_hover_text("クリックで録音を止めて、ノートに埋め込む")
                    .clicked()
                {
                    git_cmd = Some(Command::Record);
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 項目のあいだを広げて、区切りを見分けやすくする
                ui.spacing_mut().item_spacing.x = 14.0;
                if let Some(tab) = self.tabs.get(self.active) {
                    ui.weak(if tab.dirty {
                        "● 未保存"
                    } else {
                        "保存済み"
                    });
                    if self.cfg.features.word_count {
                    let counts = tab.counts();
                    ui.weak(format!("{}文字 ・ {}語", counts.chars, counts.words))
                        .on_hover_text("文字数は空白を除く。単語数は、欧文は語、日本語などは1文字を1語と数える");
                    }
                    let sel = selection_bytes(ui.ctx(), tab);
                    if self.cfg.features.word_count && !sel.is_empty() {
                        let c = robsidian_core::text::count(&tab.text[sel]);
                        ui.weak(format!("選択 {}文字 ・ {}語", c.chars, c.words));
                    }
                    if let Some(vault) = self.vault.as_ref().filter(|_| self.cfg.features.backlinks) {
                        ui.weak(format!("被リンク {}", vault.backlinks(&tab.path).len()));
                    }
                    ui.weak(&tab.path);
                }
            });
        });
        if stop_audio {
            self.player = None;
        }
        if let Some(cmd) = git_cmd {
            let ctx = ui.ctx().clone();
            self.run(cmd, &ctx);
        }
    }

    fn left_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(4.0);
        let f = self.cfg.features;
        let tabs = [
            (LeftTab::Files, "ファイル", f.file_explorer),
            (LeftTab::Search, "検索", f.search),
            (LeftTab::Tags, "タグ", f.tags_view),
            (LeftTab::Tasks, "タスク", true),
            (LeftTab::Bookmarks, "★", f.bookmarks),
        ];
        // オフにしたタブを開いていたら、出ているタブに移る
        if !tabs.iter().any(|(t, _, on)| *on && *t == self.left_tab) {
            self.left_tab = LeftTab::Tasks;
            if let Some((t, _, _)) = tabs.iter().find(|(_, _, on)| *on) {
                self.left_tab = *t;
            }
        }
        ui.horizontal(|ui| {
            for (t, name, on) in tabs {
                if on {
                    ui.selectable_value(&mut self.left_tab, t, name);
                }
            }
        });
        ui.separator();
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let Some(vault) = &self.vault else { return };
        let active = self.tabs.get(self.active).map(|t| t.path.as_str());

        match self.left_tab {
            LeftTab::Files => {
                ui.horizontal(|ui| {
                    if ui
                        .button("＋ノート")
                        .on_hover_text("新規ノート (Ctrl+N)")
                        .clicked()
                    {
                        actions.push(Action::Run(Command::NewNote));
                    }
                    if ui.button("＋フォルダ").clicked() {
                        let d = Dialog::NewFolder {
                            dir: String::new(),
                            name: String::new(),
                        };
                        actions.push(Action::Dialog(d));
                    }
                    if self.cfg.features.daily_notes
                        && ui
                            .button("今日")
                            .on_hover_text("デイリーノート (Ctrl+D)")
                            .clicked()
                    {
                        actions.push(Action::Run(Command::Daily));
                    }
                    ui.menu_button("並び", |ui| {
                        for sort in FileSort::ALL {
                            if ui
                                .selectable_label(self.cfg.file_sort == sort, sort.label())
                                .clicked()
                            {
                                self.cfg.file_sort = sort;
                                self.cfg.save();
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text("ファイルの並び順");
                });
                ui.add_space(2.0);
                if self.cfg.features.daily_notes {
                    egui::Panel::bottom("calendar").show(ui, |ui| {
                        ui.add_space(2.0);
                        let arrow = if self.cfg.show_calendar { "⏷" } else { "⏵" };
                        let title = RichText::new(format!("{arrow} カレンダー"));
                        if ui.selectable_label(false, title).clicked() {
                            self.cfg.show_calendar = !self.cfg.show_calendar;
                            self.cfg.save();
                        }
                        if !self.cfg.show_calendar {
                            return;
                        }
                        let key = (self.generation, self.calendar_month);
                        if self.calendar_marks.as_ref().is_none_or(|(k, _)| *k != key) {
                            self.calendar_marks =
                                Some((key, calendar_marks(vault, self.calendar_month)));
                        }
                        let marks = self.calendar_marks.as_ref().map(|(_, m)| m);
                        // デイリーノートを開いていれば、その日を選んだ見た目にする
                        let open = marks.and_then(|m| {
                            let day = m
                                .iter()
                                .find(|(_, (path, _))| active == Some(path.as_str()));
                            day.map(|(date, _)| *date)
                        });
                        let colors = editor::Colors::new(ui.visuals().dark_mode);
                        let month = &mut self.calendar_month;
                        let mark = |date| {
                            marks
                                .and_then(|m| m.get(&date))
                                .map_or_else(Default::default, |(_, mark)| *mark)
                        };
                        if let Some(date) = sidebar::calendar(ui, month, open, &colors, mark) {
                            actions.push(Action::Daily(date));
                        }
                        ui.add_space(4.0);
                    });
                }
                self.files.show(
                    ui,
                    vault,
                    self.generation,
                    &self.cfg,
                    active,
                    &self.landing,
                    actions,
                    &mut self.hover_cache,
                );
            }
            LeftTab::Search => {
                let edit = TextEdit::singleline(&mut self.search_query)
                    .hint_text("検索  例: rust -古い tag:memo")
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                if std::mem::take(&mut self.focus_search) {
                    response.request_focus();
                }
                let key = (self.search_query.clone(), self.generation);
                if self.search_key.as_ref() != Some(&key) {
                    self.search_hits = search::search(vault, &self.search_query, 200);
                    self.search_errors = search::query_errors(&self.search_query);
                    self.search_key = Some(key);
                }
                let query = self.search_query.trim();
                if query.is_empty() {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        saved_searches(ui, &self.workspace.searches, actions);
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    ui.weak(format!("{}件のノート", self.search_hits.len()));
                    let saved = self.workspace.searches.iter().find(|s| s.query == query);
                    match saved {
                        Some(s) => {
                            ui.weak(format!("・{}", s.name))
                                .on_hover_text("この条件は、この名前で残してあります");
                        }
                        None => {
                            if ui
                                .small_button("残す…")
                                .on_hover_text("この条件に名前を付けて残す")
                                .clicked()
                            {
                                actions.push(Action::Dialog(Dialog::SaveSearch {
                                    name: query.chars().take(30).collect(),
                                    query: query.to_string(),
                                }));
                            }
                        }
                    }
                    if ui
                        .small_button("置換…")
                        .on_hover_text(
                            "vault 全体で置き換える（変わる所を確かめてから書き換えます）",
                        )
                        .clicked()
                    {
                        actions.push(Action::ReplaceAll(plain_term(query)));
                    }
                });
                if !self.search_errors.is_empty() {
                    let text = format!("解釈できない条件: {}", self.search_errors.join("、"));
                    let text = RichText::new(text)
                        .small()
                        .color(ui.visuals().warn_fg_color);
                    ui.add(egui::Label::new(text).wrap());
                }
                let colors = self.theme.colors(self.cfg.dark);
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for hit in &self.search_hits {
                        let name = file_name(&hit.path);
                        let title = name.strip_suffix(".md").unwrap_or(name);
                        let label = ui
                            .selectable_label(
                                active == Some(hit.path.as_str()),
                                RichText::new(title).strong(),
                            )
                            .on_hover_preview(|ui| {
                                hover::note_preview(
                                    ui,
                                    vault,
                                    &mut self.hover_cache,
                                    &hit.path,
                                    None,
                                )
                            });
                        if label.clicked() {
                            let line = hit.lines.first().map(|l| l.line);
                            actions.push(Action::Open(hit.path.clone(), line));
                        }
                        for line in hit.lines.iter().take(5) {
                            // 一致した語に背景色を付ける（長い行は、一致の前後だけを見せる）
                            let (text, marks) = search_snippet(&line.text, &line.matches, 60);
                            let size = ui.style().text_styles[&egui::TextStyle::Small].size;
                            let weak = ui.visuals().weak_text_color();
                            let strong = ui.visuals().strong_text_color();
                            let mut job = egui::text::LayoutJob::default();
                            let mut at = 0;
                            let fmt = |color, background| egui::TextFormat {
                                font_id: egui::FontId::proportional(size),
                                color,
                                background,
                                ..Default::default()
                            };
                            for &(a, b) in &marks {
                                job.append(
                                    &text[at..a],
                                    0.0,
                                    fmt(weak, egui::Color32::TRANSPARENT),
                                );
                                job.append(&text[a..b], 0.0, fmt(strong, colors.find_bg));
                                at = b;
                            }
                            job.append(&text[at..], 0.0, fmt(weak, egui::Color32::TRANSPARENT));
                            let row = ui.add(egui::Button::new(job).frame(false));
                            if row.clicked() {
                                actions.push(Action::Open(hit.path.clone(), Some(line.line)));
                            }
                        }
                        ui.add_space(4.0);
                    }
                });
            }
            LeftTab::Tasks => {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.task_filter)
                            .hint_text("絞り込み 例: tag:work 予算")
                            .desired_width(ui.available_width() - 60.0),
                    );
                    ui.toggle_value(&mut self.task_show_done, "完了");
                });
                let today = chrono::Local::now().date_naive();
                let status = if self.task_show_done {
                    "task:any"
                } else {
                    "task:todo"
                };
                // 絞り込みに `task:` があれば、それに任せる
                let filter = &self.task_filter;
                let query = if filter.contains("task:") {
                    format!("sort:due {filter}")
                } else {
                    format!("{status} sort:due ({filter})")
                };
                let key = (self.generation, query.clone(), today);
                if self.task_cache.as_ref().is_none_or(|(k, _)| *k != key) {
                    let tasks = match search::run_query(vault, &query, today) {
                        search::QueryResult::Tasks(t) => t,
                        search::QueryResult::Notes(_) => Vec::new(),
                    };
                    self.task_cache = Some((key, tasks));
                }
                let Some((_, tasks)) = &self.task_cache else {
                    return;
                };
                let group = |t: &search::TaskHit| -> usize {
                    match t.task.due {
                        _ if t.task.done() => 4,
                        Some(d) if d < today => 0,
                        Some(d) if d == today => 1,
                        Some(_) => 2,
                        None => 3,
                    }
                };
                const TITLES: [&str; 5] = ["期限切れ", "今日", "今後", "期日なし", "完了"];
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if tasks.is_empty() {
                        ui.weak("タスクはありません");
                        ui.weak("ノートに `- [ ] やること` と書くと、ここに集まります。期日は `📅 2026-01-31` か `due:2026-01-31`");
                    }
                    for (g, title) in TITLES.iter().enumerate() {
                        let mut items: Vec<&search::TaskHit> = tasks.iter().filter(|t| group(t) == g).collect();
                        // 同じ区分の中は優先度の高い順（同じなら期日順のまま）
                        items.sort_by_key(|t| robsidian_core::task::Priority::rank(t.task.priority));
                        if items.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        let heading = RichText::new(format!("{title}（{}）", items.len())).strong();
                        ui.label(if g == 0 { heading.color(ui.visuals().warn_fg_color) } else { heading });
                        for t in items {
                            ui.horizontal(|ui| {
                                let mut done = t.task.done();
                                if ui.checkbox(&mut done, "").changed() {
                                    actions.push(Action::ToggleTask(t.path.clone(), t.task.line, t.task.text.clone()));
                                }
                                // 優先度（指定があるときだけ）
                                if let Some(p) = t.task.priority {
                                    use robsidian_core::task::Priority;
                                    let color = match p {
                                        Priority::Highest | Priority::High => egui::Color32::from_rgb(0xe0, 0x5a, 0x5a),
                                        Priority::Medium => egui::Color32::from_rgb(0xe0, 0x9a, 0x3a),
                                        Priority::Low | Priority::Lowest => ui.visuals().weak_text_color(),
                                    };
                                    ui.label(RichText::new(p.label()).small().strong().color(color))
                                        .on_hover_text(format!("優先度: {}", p.label()));
                                }
                                let text = if t.task.text.is_empty() { "（本文なし）" } else { t.task.text.as_str() };
                                let label = if t.task.done() { RichText::new(text).weak().strikethrough() } else { RichText::new(text) };
                                let row = ui.add(egui::Button::new(label).frame(false));
                                if row.clicked() {
                                    actions.push(Action::Open(t.path.clone(), Some(t.task.line)));
                                }
                                row.on_hover_preview(|ui| hover::note_preview(ui, vault, &mut self.hover_cache, &t.path, None));
                            });
                            let note = file_name(&t.path).trim_end_matches(".md");
                            let mut meta = match t.task.due {
                                Some(d) => format!("{note} ・ {d}"),
                                None => note.to_string(),
                            };
                            if let Some(rule) = &t.task.recurrence {
                                meta.push_str(&format!(" ・ 繰り返し {rule}"));
                            }
                            if let Some(d) = t.task.done_date {
                                meta.push_str(&format!(" ・ 完了 {d}"));
                            }
                            ui.horizontal(|ui| {
                                ui.add_space(26.0);
                                ui.weak(RichText::new(meta).small());
                            });
                        }
                    }
                });
            }
            LeftTab::Bookmarks => {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if self.workspace.bookmarks.is_empty() {
                        ui.weak("ブックマークはまだありません。");
                        ui.weak("ノートの右クリックメニューやコマンドパレットから追加できます。");
                    }
                    for path in &self.workspace.bookmarks {
                        let exists = vault.note(path).is_some();
                        let title = file_name(path).trim_end_matches(".md");
                        let text = if exists {
                            RichText::new(title)
                        } else {
                            RichText::new(format!("{title}（見つかりません）")).weak()
                        };
                        let row = ui
                            .selectable_label(active == Some(path.as_str()), text)
                            .on_hover_preview(|ui| {
                                hover::note_preview(ui, vault, &mut self.hover_cache, path, None)
                            });
                        if row.clicked() && exists {
                            actions.push(Action::Open(path.clone(), None));
                        }
                        row.context_menu(|ui| {
                            if ui.button("ブックマークから外す").clicked() {
                                actions.push(Action::ToggleBookmark(path.clone()));
                            }
                        });
                    }
                });
            }
            LeftTab::Tags => {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    if self
                        .tag_tree
                        .as_ref()
                        .is_none_or(|(g, _)| *g != self.generation)
                    {
                        let tree = sidebar::tag_tree(&vault.tags());
                        self.tag_tree = Some((self.generation, tree));
                    }
                    let tree = self.tag_tree.as_ref().map_or(&[][..], |(_, t)| t);
                    if tree.is_empty() {
                        ui.weak("タグはまだありません");
                    }
                    let mut event = None;
                    sidebar::tag_tree_ui(ui, tree, &mut event);
                    actions.extend(event.map(|e| match e {
                        sidebar::TagEvent::Search(tag) => Action::Search(format!("tag:{tag}")),
                        sidebar::TagEvent::Rename(old) => Action::Dialog(Dialog::RenameTag {
                            new: old.clone(),
                            old,
                        }),
                    }));
                });
            }
        }
    }

    fn right_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let (Some(vault), Some(tab)) = (&self.vault, self.tabs.get_mut(self.active)) else {
            return;
        };
        let cache = &mut self.hover_cache;
        let mentions_cache = &mut self.mentions;
        let related_cache = &mut self.related;
        let generation = self.generation;
        let features = self.cfg.features;
        // プラグインのパネル（このノートの中身があるもの）: (プラグイン名, 題, 中身)
        let plugin_panels: Vec<(String, String, crate::plugins::Output)> = self
            .plugins
            .list
            .iter()
            .filter(|p| {
                crate::plugins::usable(&self.cfg, vault.root(), p) == crate::plugins::Usable::Yes
            })
            .flat_map(|p| {
                p.manifest.panel.iter().map(move |panel| {
                    let key = (p.id.clone(), panel.id.clone());
                    (p.manifest.name.clone(), panel.title.clone(), key)
                })
            })
            .map(|(name, title, key)| {
                let output = self
                    .plugins
                    .panels
                    .get(&key)
                    .filter(|x| x.note == tab.path)
                    .map_or(crate::plugins::Output::Running, |x| x.output.clone());
                (name, title, output)
            })
            .collect();
        let plugin_md = &mut self.plugin_md;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if features.backlinks {
            ui.add_space(4.0);
            let backlinks = vault.backlinks(&tab.path);
            ui.strong(format!("バックリンク ({})", backlinks.len()));
            ui.add_space(2.0);
            if backlinks.is_empty() {
                ui.weak("このノートへのリンクはありません");
            }
            let mut last_source = "";
            for link in backlinks {
                if *link.source != *last_source {
                    last_source = &link.source;
                    let name = file_name(&link.source);
                    let title = name.strip_suffix(".md").unwrap_or(name);
                    if ui
                        .selectable_label(false, title)
                        .on_hover_preview(|ui| hover::note_preview(ui, vault, cache, &link.source, None))
                        .clicked()
                    {
                        actions.push(Action::Open(link.source.to_string(), Some(link.line)));
                    }
                }
                let text = RichText::new(vault.line(&link.source, link.line))
                    .small()
                    .weak();
                if ui.add(egui::Button::new(text).frame(false)).clicked() {
                    actions.push(Action::Open(link.source.to_string(), Some(link.line)));
                }
            }

            ui.add_space(6.0);
            let header = egui::CollapsingHeader::new(RichText::new("未リンクの言及").strong())
                .id_salt("unlinked-mentions")
                .default_open(false)
                .show(ui, |ui| {
                    if mentions_cache
                        .as_ref()
                        .is_none_or(|(g, p, _)| *g != generation || *p != tab.path)
                    {
                        let found = vault.unlinked_mentions(&tab.path);
                        *mentions_cache = Some((generation, tab.path.clone(), found));
                    }
                    let Some((_, _, mentions)) = mentions_cache.as_ref() else {
                        return;
                    };
                    if mentions.is_empty() {
                        ui.weak("このノートの名前は、リンクにならずに書かれていません");
                        return;
                    }
                    ui.horizontal(|ui| {
                        ui.weak(format!("{}件", mentions.len()));
                        if ui
                            .small_button("すべてリンクにする")
                            .on_hover_text("言及をすべて [[リンク]] に書き換えます（各ノートの履歴から戻せます）")
                            .clicked()
                        {
                            actions.push(Action::LinkMentions(mentions.clone(), tab.path.clone()));
                        }
                    });
                    let mut last_source = "";
                    for m in mentions {
                        if m.source != last_source {
                            last_source = &m.source;
                            let title = file_name(&m.source).trim_end_matches(".md");
                            let row = ui
                                .selectable_label(false, title)
                                .on_hover_preview(|ui| hover::note_preview(ui, vault, cache, &m.source, None));
                            if row.clicked() {
                                actions.push(Action::Open(m.source.clone(), Some(m.line)));
                            }
                        }
                        ui.horizontal(|ui| {
                            if ui.small_button("リンク").clicked() {
                                actions.push(Action::LinkMentions(vec![m.clone()], tab.path.clone()));
                            }
                            let job = mention_job(ui, m);
                            if ui.add(egui::Button::new(job).frame(false)).clicked() {
                                actions.push(Action::Open(m.source.clone(), Some(m.line)));
                            }
                        });
                    }
                });
            // 閉じている間は結果を捨てる（大きなvaultで無駄に走査しないよう、開いているときだけ計算する）
            if header.body_returned.is_none() {
                *mentions_cache = None;
            }
            }

            if features.related {
            ui.add_space(6.0);
            let header = egui::CollapsingHeader::new(RichText::new("関連ノート").strong())
                .id_salt("related-notes")
                .default_open(true)
                .show(ui, |ui| {
                    // 別のノートに移ったら計算し直す。同じノートの編集中は、索引が変わっても数秒は使い回す
                    // （密な大きいvaultでは1回に数十ミリ秒かかるため、保存のたびには計算しない）
                    let stale = related_cache.as_ref().is_none_or(|(g, p, at, _)| {
                        *p != tab.path || (*g != generation && at.elapsed() > RELATED_REFRESH)
                    });
                    if stale {
                        let found = robsidian_core::related::related(vault, &tab.path, 8);
                        *related_cache = Some((generation, tab.path.clone(), Instant::now(), found));
                    }
                    let Some((_, _, _, found)) = related_cache.as_ref() else {
                        return;
                    };
                    if found.is_empty() {
                        ui.weak("リンク先・リンク元・タグが共通するノートはありません");
                        return;
                    }
                    for r in found {
                        let title = file_name(&r.path).trim_end_matches(".md");
                        let mut why = Vec::new();
                        if !r.links.is_empty() {
                            let names: Vec<&str> = r
                                .links
                                .iter()
                                .take(5)
                                .map(|l| file_name(l).trim_end_matches(".md"))
                                .collect();
                            let more = if r.links.len() > 5 { " ほか" } else { "" };
                            why.push(format!("共通のつながり: {}{more}", names.join("、")));
                        }
                        if !r.tags.is_empty() {
                            let tags: Vec<String> = r.tags.iter().map(|t| format!("#{t}")).collect();
                            why.push(format!("共通のタグ: {}", tags.join(" ")));
                        }
                        let row = ui
                            .selectable_label(false, title)
                            .on_hover_preview(|ui| {
                                ui.weak(why.join("\n"));
                                ui.separator();
                                hover::note_preview(ui, vault, cache, &r.path, None);
                            });
                        if row.clicked() {
                            actions.push(Action::Open(r.path.clone(), None));
                        }
                        ui.label(RichText::new(why.join(" ・ ")).small().weak());
                    }
                });
            if header.body_returned.is_none() {
                *related_cache = None;
            }
            }

            // 発リンク（このノートから出ているリンク。存在しないリンク先は薄く表示し、クリックで作る）
            if features.outgoing_links {
            ui.add_space(6.0);
            let outgoing = vault.outgoing(&tab.path);
            let mut seen = std::collections::HashSet::new();
            let targets: Vec<(String, Option<&str>)> = outgoing
                .iter()
                .filter(|(l, _)| !l.target.is_empty())
                .filter_map(|(l, dst)| {
                    let key = dst.map_or_else(|| l.target.to_lowercase(), str::to_string);
                    seen.insert(key).then(|| (l.target.clone(), *dst))
                })
                .collect();
            egui::CollapsingHeader::new(RichText::new(format!("発リンク ({})", targets.len())).strong())
                .id_salt("outgoing-links")
                .default_open(false)
                .show(ui, |ui| {
                    if targets.is_empty() {
                        ui.weak("このノートからのリンクはありません");
                    }
                    for (target, dst) in &targets {
                        match dst {
                            Some(path) => {
                                let title = file_name(path).trim_end_matches(".md");
                                let row = ui
                                    .selectable_label(false, title)
                                    .on_hover_preview(|ui| hover::note_preview(ui, vault, cache, path, None));
                                if row.clicked() {
                                    actions.push(Action::Open(path.to_string(), None));
                                }
                            }
                            None => {
                                let label = RichText::new(format!("{target}（未作成）")).weak();
                                if ui
                                    .selectable_label(false, label)
                                    .on_hover_text("クリックでノートを作ります")
                                    .clicked()
                                {
                                    actions.push(Action::FollowLink {
                                        target: target.clone(),
                                        from: tab.path.clone(),
                                    });
                                }
                            }
                        }
                    }
                });

            }

            // 脚注（あるときだけ）。定義の行へ移動する
            let notes = if features.footnotes {
                // 本文が変わったら作り直す（入力の途中は前の結果のまま）
                let stale = tab
                    .footnotes
                    .as_ref()
                    .is_none_or(|(v, _)| *v != tab.version && !tab.typing());
                if stale {
                    tab.footnotes = Some((tab.version, robsidian_core::text::footnotes(&tab.text)));
                }
                tab.footnotes.as_ref().map(|(_, n)| n.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            if !notes.is_empty() {
                ui.add_space(6.0);
                egui::CollapsingHeader::new(RichText::new(format!("脚注 ({})", notes.len())).strong())
                    .id_salt("footnotes")
                    .default_open(true)
                    .show(ui, |ui| {
                        for note in &notes {
                            let text = if note.text.is_empty() {
                                "（定義がありません）".to_string()
                            } else {
                                note.text.clone()
                            };
                            let label = format!("[^{}] {text}", note.id);
                            let row = ui.selectable_label(false, label).on_hover_text(format!(
                                "本文から{}か所で参照",
                                note.refs.len()
                            ));
                            if row.clicked() {
                                let line = note.line.or_else(|| note.refs.first().copied());
                                actions.push(Action::Open(tab.path.clone(), line));
                            }
                        }
                    });
            }

            // プラグインのパネル
            for (name, title, output) in &plugin_panels {
                ui.add_space(6.0);
                egui::CollapsingHeader::new(RichText::new(title).strong())
                    .id_salt(("plugin-panel", name, title))
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        match output {
                            crate::plugins::Output::Running => {
                                ui.weak("作っています…");
                            }
                            crate::plugins::Output::Failed(e) => {
                                ui.colored_label(ui.visuals().error_fg_color, e);
                            }
                            crate::plugins::Output::Done(md) if md.trim().is_empty() => {
                                ui.weak("（空）");
                            }
                            crate::plugins::Output::Done(md) => {
                                CommonMarkViewer::new().show(ui, plugin_md, md);
                            }
                        }
                    })
                    .header_response
                    .on_hover_text(format!("プラグイン「{name}」"));
            }

            if !features.outline {
                return;
            }
            ui.add_space(10.0);
            ui.separator();
            ui.strong("アウトライン");
            ui.add_space(2.0);
            if tab
                .outline
                .as_ref()
                .is_none_or(|(v, _)| *v != tab.version && !tab.typing())
            {
                tab.outline = Some((tab.version, parse::parse(&tab.text).headings));
            }
            let headings = tab.outline.as_ref().map_or(&[][..], |(_, h)| h.as_slice());
            if headings.is_empty() {
                ui.weak("見出しはありません");
            }
            for h in headings {
                ui.horizontal(|ui| {
                    ui.add_space(f32::from(h.level.saturating_sub(1)) * 10.0);
                    let row = ui.selectable_label(false, &h.text);
                    if row.clicked() {
                        actions.push(Action::Open(tab.path.clone(), Some(h.line)));
                    }
                    row.context_menu(|ui| {
                        if ui.button("見出しを改名…").clicked() {
                            let dialog = Dialog::rename_heading(&tab.path, h);
                            actions.push(Action::Dialog(dialog));
                        }
                    });
                });
            }
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        use crate::ribbon::{button as icon_button, Icon};
        ui.horizontal(|ui| {
            let on = ui.visuals().selection.bg_fill;
            if icon_button(
                ui,
                Icon::SidebarLeft,
                24.0,
                self.cfg.show_left.then_some(on),
            )
            .on_hover_text("左サイドバーの表示切替 (Ctrl+\\)")
            .clicked()
            {
                self.cfg.show_left = !self.cfg.show_left;
            }
            let mut mode = self.cfg.view_mode;
            egui::ComboBox::from_id_salt("view_mode")
                .selected_text(mode.label())
                .width(0.0)
                .show_ui(ui, |ui| {
                    for m in ViewMode::ALL {
                        ui.selectable_value(&mut mode, m, m.label());
                    }
                })
                .response
                .on_hover_text("表示モード（Ctrl+E で順に切り替え）");
            self.cfg.view_mode = mode;
            let split = self.panes.is_split();
            ui.menu_button("ペイン分割", |ui| {
                if ui.button("右に分割").clicked() {
                    actions.push(Action::Run(Command::ToggleSplit));
                }
                if ui.button("下に分割").clicked() {
                    actions.push(Action::Run(Command::SplitDown));
                }
                if ui
                    .add_enabled(split, egui::Button::new("このペインを閉じる"))
                    .clicked()
                {
                    actions.push(Action::Run(Command::ClosePane));
                }
            })
            .response
            .on_hover_text("ペインを左右・上下に分ける。タブはドラッグで並べ替えたり、ほかのペインへ移したりできる");
            if self.cfg.features.graph
                && ui
                    .selectable_label(self.show_graph, "グラフ")
                    .on_hover_text("グラフビュー (Ctrl+G)")
                    .clicked()
            {
                self.show_graph = !self.show_graph;
            }
            ui.separator();
            // 右端に右サイドバーのボタンを置く分を残す。分割しているときは、タブはペインごとに出す
            let tabs_width = (ui.available_width() - 32.0).max(0.0);
            if !split {
                let pane = self.panes.focused;
                ScrollArea::horizontal()
                    .id_salt("tabs")
                    .max_width(tabs_width)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| self.tab_bar(ui, pane, actions));
                    });
            } else {
                ui.add_space(tabs_width);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let on = ui.visuals().selection.bg_fill;
                if icon_button(
                    ui,
                    Icon::SidebarRight,
                    24.0,
                    self.cfg.show_right.then_some(on),
                )
                .on_hover_text("右サイドバーの表示切替 (Ctrl+J)")
                .clicked()
                {
                    self.cfg.show_right = !self.cfg.show_right;
                }
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if self.vault.is_none() {
            return self.welcome(ui, actions);
        }
        self.sync_panes();
        {
            let _t = crate::profile::span("toolbar");
            self.toolbar(ui, actions);
        }
        ui.separator();

        if let (Some(view), Some(vault)) = (self.canvas_view.as_mut(), self.vault.as_ref()) {
            use crate::canvas_view::Outcome;
            let colors = self.theme.colors(self.cfg.dark);
            match view.show(ui, vault, &colors) {
                Some(Outcome::Open(path)) => {
                    self.canvas_view = None;
                    actions.push(Action::Open(path, None));
                }
                Some(Outcome::OpenUrl(url)) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
                Some(Outcome::OpenExternal(path)) => {
                    self.open_external(&path);
                }
                Some(Outcome::Close) => self.canvas_view = None,
                None => {}
            }
            // 編集した内容をファイルに書く
            if let (Some(view), Some(vault)) = (self.canvas_view.as_mut(), self.vault.as_mut()) {
                if let Some(json) = view.take_save() {
                    match vault.write_file(&view.path, json.as_bytes()) {
                        Ok(()) => view.saved(vault),
                        Err(e) => actions
                            .push(Action::Toast(format!("キャンバスを保存できません: {e:#}"))),
                    }
                }
            }
            return;
        }
        if let (Some(view), Some(vault)) = (self.base_view.as_mut(), self.vault.as_ref()) {
            use crate::base_view::Outcome;
            match view.show(ui, vault, self.generation) {
                Some(Outcome::Open(path)) => {
                    self.base_view = None;
                    actions.push(Action::Open(path, None));
                }
                Some(Outcome::OpenExternal(path)) => {
                    self.open_external(&path);
                }
                Some(Outcome::Close) => self.base_view = None,
                None => {}
            }
            return;
        }

        if self.show_graph {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.graph.local, true, "ローカル（現在のノート周辺）");
                ui.selectable_value(&mut self.graph.local, false, "vault全体");
                ui.weak("ドラッグで移動・ホイールで拡大縮小・クリックで開く");
            });
            if let Some(vault) = &self.vault {
                let current = self.tabs.get(self.active).map(|t| t.path.as_str());
                if let Some(path) = self.graph.show(ui, vault, self.generation, current) {
                    actions.push(Action::Open(path, None));
                }
            }
            return;
        }

        if self.tabs.is_empty() {
            ui.add_space(ui.available_height() * 0.3);
            ui.vertical_centered(|ui| {
                ui.heading("ノートが開かれていません");
                ui.add_space(8.0);
                ui.weak("Ctrl+P  ノートを開く / 作る");
                ui.weak("Ctrl+N  新規ノート");
                ui.weak("Ctrl+D  今日のデイリーノート");
                ui.weak("Ctrl+Shift+F  全文検索");
                ui.weak("Ctrl+Shift+P  コマンドパレット");
            });
            return;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.conflict_banner(ui);
        self.encoding_banner(ui);
        if self.cfg.view_mode != ViewMode::Preview {
            self.find_bar(ui);
        }
        set_pane(self.panes.focused);
        if !self.panes.is_split() {
            let body = ui.available_rect_before_wrap();
            self.view_ui(ui, actions);
            let id = self.panes.focused;
            self.drop_zone(ui, body, id, actions);
            return;
        }
        // 分割の木に沿って、ペインを並べて描く
        self.pane_clicked = None;
        let root = self.panes.root.clone();
        self.node_ui(ui, &root, Vec::new(), actions);
        // フォーカスの無いペインを押した、またはそのエディタにフォーカスが移ったら、そちらに移る
        let focused = self.panes.focused;
        let editor_focus = self.panes.order().into_iter().find(|&id| {
            id != focused
                && self
                    .panes
                    .current(id)
                    .is_some_and(|p| ui.ctx().memory(|m| m.has_focus(editor_id_in(p, id))))
        });
        if let Some(id) = self.pane_clicked.or(editor_focus) {
            self.focus_pane(id);
        }
        set_pane(self.panes.focused);
    }

    /// タブをペインの本文の上でドラッグしているとき、落とし先を見せる。
    /// 右端・下端に落とすとそちらに新しいペインを作り、真ん中に落とすとこのペインに移す
    fn drop_zone(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        pane: usize,
        actions: &mut Vec<Action>,
    ) {
        use crate::panes::Dir;
        let ctx = ui.ctx().clone();
        let Some(drag) = egui::DragAndDrop::payload::<TabDrag>(&ctx) else {
            return;
        };
        let Some(pos) = ctx.pointer_interact_pos().filter(|p| rect.contains(*p)) else {
            return;
        };
        // 右の4分の1・下の4分の1は分割、それ以外はこのペインへ
        let zone = if pos.x > rect.right() - rect.width() * 0.25 {
            Some((
                Dir::Row,
                egui::Rect::from_min_max(egui::pos2(rect.center().x, rect.top()), rect.max),
            ))
        } else if pos.y > rect.bottom() - rect.height() * 0.25 {
            Some((
                Dir::Column,
                egui::Rect::from_min_max(egui::pos2(rect.left(), rect.center().y), rect.max),
            ))
        } else {
            None
        };
        let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.25);
        let stroke = egui::Stroke::new(2.0, ui.visuals().selection.stroke.color);
        let shown = zone.map_or(rect, |(_, r)| r);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique(("tab-drop", pane)),
        ));
        painter.rect(
            shown.shrink(2.0),
            6.0,
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let released = ctx.input(|i| i.pointer.any_released());
        if released {
            egui::DragAndDrop::clear_payload(&ctx);
            match zone {
                Some((dir, _)) => {
                    actions.push(Action::SplitWith(drag.0.clone(), drag.1, pane, dir));
                }
                None if drag.1 != pane => {
                    actions.push(Action::MoveTab(drag.0.clone(), drag.1, pane, None));
                }
                None => {}
            }
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(ui.available_height() * 0.25);
        ui.vertical_centered(|ui| {
            ui.heading("Robsidian");
            ui.weak("Markdownフォルダ（Obsidianのvaultもそのまま）を開いてください");
            ui.add_space(12.0);
            if ui.button("vaultフォルダを開く…").clicked() {
                actions.push(Action::Run(Command::OpenVault));
            }
            if !self.cfg.recent_vaults.is_empty() {
                ui.add_space(16.0);
                ui.weak("最近開いたvault");
                for path in &self.cfg.recent_vaults {
                    if ui.link(path.display().to_string()).clicked() {
                        actions.push(Action::OpenVault(path.clone()));
                    }
                }
            }
        });
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, live: bool) {
        let _t = crate::profile::span("editor_ui");
        let Self {
            tabs,
            vault,
            completion,
            completion_dismissed,
            cfg,
            active,
            deferred_events,
            ime_composing,
            hover_cache,
            embed_cache,
            embed_heights,
            query_heights,
            query_results,
            generation,
            find: find_bar,
            vim: vim_state,
            theme,
            callout_folds,
            props_panel,
            player,
            plugins,
            ..
        } = self;
        let (Some(tab), Some(vault)) = (tabs.get_mut(*active), vault.as_ref()) else {
            return;
        };
        let ctx = ui.ctx().clone();
        let id = editor_id(&tab.path);
        let size = cfg.font_size;
        let colors = theme.colors(cfg.dark);

        // 補完ポップアップが開いている間は、決定/移動キーをエディタより先に受け取る
        let mut accept = false;
        if let Some(c) = completion.as_mut().filter(|c| !c.items.is_empty()) {
            ctx.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    c.selected = (c.selected + 1) % c.items.len();
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    c.selected = (c.selected + c.items.len() - 1) % c.items.len();
                }
                accept = input.consume_key(Modifiers::NONE, Key::Enter)
                    | input.consume_key(Modifiers::NONE, Key::Tab);
                if input.consume_key(Modifiers::NONE, Key::Escape) {
                    *completion_dismissed = Some(c.start);
                }
            });
        }

        let mut scroll_to_cursor: Option<CCursor> = None;
        // UTF-8 でないノートは、選択とコピーだけできる
        let read_only = tab.encoding.is_some() && tab.conflict.is_none();
        // ---- Vimキーバインド ----
        let vim_on = cfg.vim && !read_only;
        if vim_state.helix != cfg.helix {
            // 流派を切り替えたら、途中のキーや選択を捨てる
            *vim_state = Vim::default();
            vim_state.helix = cfg.helix;
        }
        if vim_on && ctx.memory(|m| m.has_focus(id)) {
            let normal = vim_state.mode != vim::Mode::Insert;
            let mut keys = Vec::new();
            ctx.input_mut(|input| {
                input.events.retain(|e| {
                    if !normal {
                        // 挿入モードでは Esc（と Ctrl+[）だけを受け取る
                        let esc = matches!(e, egui::Event::Key { key: Key::Escape, pressed: true, .. })
                            || matches!(e, egui::Event::Key { key: Key::OpenBracket, pressed: true, modifiers, .. } if modifiers.command_only());
                        if esc {
                            keys.push(vim::Key::Esc);
                        }
                        return !esc;
                    }
                    match vim_keys(e) {
                        Some(ks) => {
                            keys.extend(ks);
                            false
                        }
                        // ノーマルモードでは、本文を直接変える入力をエディタに渡さない
                        None => !changes_text(e) || is_navigation(e),
                    }
                });
            });
            if !keys.is_empty() {
                let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                let range = state.cursor.char_range().unwrap_or_default();
                let (primary, secondary) = (
                    editor::byte_of_char(&tab.text, range.primary.index.0),
                    editor::byte_of_char(&tab.text, range.secondary.index.0),
                );
                // エンジンが置いた選択のままなら、エンジンの頭の位置を使う（選択の表示では、
                // 主の端が頭の次の文字になっているため、そのまま読むと1文字ずつずれる）
                let mut cursor = match vim_state.synced {
                    Some((p, s, head)) if (p, s) == (primary, secondary) => {
                        head.min(tab.text.len())
                    }
                    _ => primary,
                };
                // Vim のノーマルモードではカーソルを改行の上に置かない（Helix は行末の改行も選べる）
                if vim_state.mode == vim::Mode::Normal && !vim_state.helix {
                    cursor = vim::clamp_normal(&tab.text, cursor);
                }
                let mut undoer = state.undoer();
                let mut changed = false;
                // 1行や1語ずつの移動は、畳んだ見出しの中を飛び越す（検索や `G` では、そこを開く）
                let steps = keys.iter().all(|k| {
                    matches!(k, vim::Key::Char(c) if "hjklwbeWBE{}".contains(*c) || c.is_ascii_digit())
                        || matches!(k, vim::Key::CtrlD | vim::Key::CtrlU)
                });
                let vertical = keys.iter().any(|k| {
                    matches!(
                        k,
                        vim::Key::Char('j' | 'k' | '{' | '}') | vim::Key::CtrlD | vim::Key::CtrlU
                    )
                });
                let from = cursor;
                for key in keys {
                    let before = (
                        CCursorRange::one(CCursor::new(editor::char_of_byte(&tab.text, cursor))),
                        tab.text.clone(),
                    );
                    let fx = vim_state.handle(&mut tab.text, &mut cursor, key);
                    if fx.changed {
                        // 1キーの変更を1回の「元に戻す」にする
                        undoer.add_undo(&before);
                        changed = true;
                    }
                    if let Some(y) = fx.yank {
                        ctx.copy_text(y);
                    }
                    match fx.cmd {
                        Some(vim::Cmd::Undo(n) | vim::Cmd::Redo(n)) => {
                            let redo = matches!(fx.cmd, Some(vim::Cmd::Redo(_)));
                            for _ in 0..n {
                                let current = (
                                    CCursorRange::one(CCursor::new(editor::char_of_byte(
                                        &tab.text, cursor,
                                    ))),
                                    tab.text.clone(),
                                );
                                let restored = if redo {
                                    undoer.redo(&current).cloned()
                                } else {
                                    undoer.undo(&current).cloned()
                                };
                                let Some((range, text)) = restored else { break };
                                tab.text = text;
                                cursor = vim::clamp_normal(
                                    &tab.text,
                                    editor::byte_of_char(&tab.text, range.primary.index.0),
                                );
                                vim_state.anchor = cursor;
                                changed = true;
                            }
                        }
                        Some(cmd) => actions.push(Action::Vim(cmd)),
                        None => {}
                    }
                }
                if let Some(to) = tab
                    .folds
                    .skip(&tab.text, from, cursor, vertical)
                    .filter(|_| steps)
                {
                    cursor = to;
                }
                state.set_undoer(undoer);
                let to_char = |b: usize| CCursor::new(editor::char_of_byte(&tab.text, b));
                let range = match vim_state.selection(&tab.text, cursor) {
                    Some((a, b)) if cursor < vim_state.anchor => {
                        CCursorRange::two(to_char(b), to_char(a))
                    }
                    Some((a, b)) => CCursorRange::two(to_char(a), to_char(b)),
                    None => CCursorRange::one(to_char(cursor)),
                };
                state.cursor.set_char_range(Some(range));
                state.store(&ctx, id);
                vim_state.synced = Some((
                    editor::byte_of_char(&tab.text, range.primary.index.0),
                    editor::byte_of_char(&tab.text, range.secondary.index.0),
                    cursor,
                ));
                scroll_to_cursor = Some(to_char(cursor));
                tab.cursor = cursor;
                if changed {
                    // 版を上げて、プレビューやアウトラインを作り直させる
                    tab.version += 1;
                    tab.dirty = true;
                    tab.edited_at = Some(Instant::now());
                }
            }
        }

        // ---- 編集補助（リストの継続、インデント、チェックボックス、強調、括弧、貼り付け） ----
        let popup_open = completion.as_ref().is_some_and(|c| !c.items.is_empty());
        let helpers = !read_only && (!vim_on || vim_state.mode == vim::Mode::Insert);
        if helpers && ctx.memory(|m| m.has_focus(id)) && !popup_open && !*ime_composing {
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let range = state.cursor.char_range();
            let chars = range.map_or(0..0, |r| {
                let r = r.as_sorted_char_range();
                r.start.0..r.end.0
            });
            let sel = editor::byte_of_char(&tab.text, chars.start)
                ..editor::byte_of_char(&tab.text, chars.end);
            let text = &tab.text;
            let (smart_lists, auto_pair) = (cfg.smart_lists, cfg.auto_pair);
            let picked = ctx.input_mut(|input| {
                take_edit_event(&mut input.events, deferred_events, |key| match key {
                    EditKey::Enter if !smart_lists => None,
                    EditKey::Tab(_) if !smart_lists => None,
                    EditKey::Type(_) if !auto_pair => None,
                    EditKey::Enter => table::navigate(text, sel.clone(), table::Move::Down)
                        .or_else(|| edit::on_enter(text, sel.clone()))
                        .map(Some),
                    EditKey::Tab(back) => {
                        let to = if *back {
                            table::Move::Prev
                        } else {
                            table::Move::Next
                        };
                        table::navigate(text, sel.clone(), to)
                            .or_else(|| edit::on_tab(text, sel.clone(), *back))
                            .map(Some)
                    }
                    EditKey::Checkbox => Some(Some(edit::toggle_checkbox(text, sel.clone()))),
                    EditKey::Wrap(marker) => {
                        Some(Some(edit::toggle_wrap(text, sel.clone(), marker)))
                    }
                    EditKey::Type(ch) => edit::on_type(text, sel.clone(), *ch).map(Some),
                    EditKey::Paste(pasted) => edit::paste_url(text, sel.clone(), pasted)
                        .or_else(|| table::paste_tsv(text, sel.clone(), pasted))
                        .map(Some),
                    EditKey::PasteImage(_) => Some(None),
                })
            });
            match picked {
                Some((_, Some(change))) => {
                    // 表のセルの移動のように、カーソルだけが動くこともある
                    let changed = tab.text[change.range.clone()] != change.insert;
                    if changed {
                        // 変更前の状態をTextEditの「元に戻す」履歴に積んでおく（Ctrl+Zで戻せるように）
                        let mut undoer = state.undoer();
                        undoer.add_undo(&(range.unwrap_or_default(), tab.text.clone()));
                        state.set_undoer(undoer);
                        change.apply(&mut tab.text);
                        tab.dirty = true;
                        tab.edited_at = Some(Instant::now());
                        tab.version += 1;
                    }
                    let a = CCursor::new(editor::char_of_byte(&tab.text, change.select.start));
                    let b = CCursor::new(editor::char_of_byte(&tab.text, change.select.end));
                    let new_range = if a == b {
                        CCursorRange::one(a)
                    } else {
                        CCursorRange::two(a, b)
                    };
                    state.cursor.set_char_range(Some(new_range));
                    state.store(&ctx, id);
                    tab.cursor = change.select.end;
                }
                Some((EditKey::PasteImage(image), None)) => {
                    tab.cursor = sel.end;
                    actions.push(Action::PasteImage(image));
                }
                _ => {}
            }
        }

        if tab.focus {
            // ダイアログを閉じた直後のフレームでは、egui が前のフレームのモーダルより下へのフォーカスを止める。
            // その間は要求を保留し、次のフレームで要求し直す
            if ctx.memory(|m| m.is_above_modal_layer(ui.layer_id())) {
                tab.focus = false;
                ctx.memory_mut(|m| m.request_focus(id));
            } else {
                ctx.request_repaint();
            }
        }
        // ライブ表示ではfrontmatterを畳むので、カーソルが入り込まないよう本文の先頭へ寄せる
        let fm_end = if live {
            robsidian_core::props::block(&tab.text).map(|r| r.end)
        } else {
            None
        };
        if let (Some(end), true) = (fm_end, ctx.memory(|m| m.has_focus(id))) {
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let end_char = editor::char_of_byte(&tab.text, end);
            if state
                .cursor
                .char_range()
                .is_none_or(|r| r.primary.index.0 < end_char)
            {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(end_char))));
                state.store(&ctx, id);
                tab.cursor = end;
            }
        }
        if let Some(byte) = tab.place_cursor.take() {
            let ccursor = CCursor::new(editor::char_of_byte(&tab.text, byte));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(ccursor)));
            state.store(&ctx, id);
            tab.cursor = byte;
        }
        let mut scroll_to = scroll_to_cursor.take();
        if let Some(range) = tab.select.take() {
            let a = CCursor::new(editor::char_of_byte(&tab.text, range.start));
            let b = CCursor::new(editor::char_of_byte(&tab.text, range.end));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(if a == b {
                CCursorRange::one(a)
            } else {
                CCursorRange::two(a, b)
            }));
            state.store(&ctx, id);
            tab.cursor = range.end;
            scroll_to = Some(b);
        }
        if let Some(line) = tab.jump.take() {
            let byte = editor::line_start(&tab.text, line);
            let ccursor = CCursor::new(editor::char_of_byte(&tab.text, byte));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(ccursor)));
            state.store(&ctx, id);
            ctx.memory_mut(|m| m.request_focus(id));
            scroll_to = Some(ccursor);
        }

        // リンクや検索で移った先が畳まれていたら、開く
        if !tab.folds.hidden().is_empty() {
            let state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            if let Some(r) = state.cursor.char_range() {
                let at = editor::byte_of_char(&tab.text, r.primary.index.0);
                tab.folds.reveal(&tab.text, at);
            }
        }

        // Live Preview: カーソル（選択範囲）が触れている要素だけ記法を見せる。
        // 組版はTextEditが入力を処理する前の状態で決めるので、カーソルが動いた直後は1フレーム遅れる
        // （下で再描画を要求して追従させる）。
        let span = |range: Option<CCursorRange>| {
            range.map(|r| {
                let (a, b) = (r.primary.index.0, r.secondary.index.0);
                (a.min(b), a.max(b))
            })
        };
        let focused = ctx.memory(|m| m.has_focus(id));
        let cursor = if live && focused {
            span(TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range()))
        } else {
            None
        };

        // 画像の埋め込みは、読み込み済みならその場に表示する
        let max_width =
            (ui.available_width() - 2.0 * side_margin(ui.available_width(), cfg) - 24.0).max(80.0);
        let pending = std::cell::Cell::new(false);
        let note_path = tab.path.clone();
        let embed_key = |path: &str, heading: Option<&str>| {
            format!("{path}#{}@{}", heading.unwrap_or(""), max_width as u32)
        };
        let query_key = |query: &str| format!("{query}@{}", max_width as u32);
        let query_height = |query: &str| -> Option<f32> {
            Some(
                query_heights
                    .get(&query_key(query))
                    .copied()
                    .unwrap_or(EMBED_ESTIMATE),
            )
        };
        let note_embed = |target: &str| -> Option<f32> {
            let heading = hover::split_target(target).1;
            let path = hover::embed_path(vault, target, &note_path)?;
            let height = embed_heights.get(&embed_key(&path, heading)).copied();
            Some(height.unwrap_or(EMBED_ESTIMATE))
        };
        let load_image = |target: &str| -> Option<(egui::TextureId, egui::Vec2)> {
            let rel = vault
                .resolve_file(target, &note_path)
                .filter(|p| preview::is_image(p))?;
            let uri = preview::file_uri(vault, rel);
            let options = egui::TextureOptions::LINEAR;
            match ctx.try_load_texture(&uri, options, egui::load::SizeHint::default()) {
                Ok(egui::load::TexturePoll::Ready { texture }) => {
                    let scale = (max_width / texture.size.x)
                        .min(420.0 / texture.size.y)
                        .min(1.0);
                    Some((texture.id, texture.size * scale))
                }
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    pending.set(true);
                    None
                }
                Err(_) => None,
            }
        };
        let image_size = |target: &str| load_image(target).map(|(_, size)| size);

        let (marks, current_mark) = find_bar
            .as_ref()
            .filter(|f| f.key.as_ref().is_some_and(|k| k.0 == tab.path))
            .map_or((&[][..], None), |f| (&f.matches[..], f.current));
        let marks_key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            // テーマの色が変わったら組版をやり直す
            let folds = tab.folds.version;
            (marks, current_mark, theme.generation, folds).hash(&mut h);
            h.finish()
        };
        let key: LayoutKey = (size, cfg.dark, live, cursor, max_width as u32, marks_key);
        // カーソルと検索の一致のほかが変わったら、ブロックごとの組版も捨てる
        let blocks_key = (size, cfg.dark, live, max_width as u32, theme.generation);
        let pane = PANE.with(std::cell::Cell::get);
        let layout = tab.layouts.entry(pane).or_default();
        let stale = std::mem::take(&mut layout.stale);
        if layout.blocks_key != Some(blocks_key) || stale {
            layout.blocks_key = Some(blocks_key);
            layout.blocks.clear();
        }
        if layout.key != Some(key) || stale {
            layout.key = Some(key);
            layout.blocks.invalidate();
        }
        let Tab {
            text,
            layouts,
            folds,
            ..
        } = tab;
        let blocks = &mut layouts.entry(pane).or_default().blocks;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            let _t = crate::profile::span("editor.layouter");
            if blocks.needs(buf.as_str()) {
                let _t = crate::profile::span("editor.decorate");
                folds.sync(buf.as_str());
                let math_size = |tex: &str, display: bool| {
                    let b = math_view::layout(
                        &ctx,
                        tex,
                        math_font(size, display),
                        display,
                        colors.text,
                    );
                    Some(b.size())
                };
                let fold_path = tab.path.clone();
                let callout_open =
                    |line: usize| callout_folds.get(&(fold_path.clone(), line)).copied();
                let options = editor::Options {
                    size,
                    colors: &colors,
                    live,
                    cursor,
                    image: &image_size,
                    note_embed: &note_embed,
                    math: &math_size,
                    callout_open: &callout_open,
                    query: &query_height,
                    hide_frontmatter: live && cfg.features.properties,
                    hidden: folds.hidden(),
                    marks,
                    current_mark,
                };
                blocks.update(buf.as_str(), &options);
            }
            // 組み立て済みの文は egui が段落ごとに覚えている。毎回 egui に頼むこと
            // （頼まない描画があると、egui は使われなかった段落を捨て、次の編集で全体を組み直すことになる）
            let mut job = blocks.job().clone();
            job.wrap.max_width = wrap_width;
            let _t = crate::profile::span("editor.galley");
            ui.fonts_mut(|f| f.layout_job(job))
        };

        let side = side_margin(ui.available_width(), cfg);
        let block_cursor = vim_on && vim_state.mode != vim::Mode::Insert;
        let mut props_changed: Option<String> = None;
        let (output, background, painter) = ScrollArea::vertical()
            .id_salt(("editor-scroll", id))
            .auto_shrink(false)
            .show(ui, |ui| {
                let (output, background) = egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 0,
                        top: 12,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.add_space(side);
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - side).max(80.0));
                                // 文字より後ろに描く装飾（コードブロックの背景）の場所を先に確保しておく
                                if live && cfg.features.properties {
                                    if let Some(new) =
                                        props_panel.show(ui, &note_path, text, &colors, vault)
                                    {
                                        props_changed = Some(new);
                                    }
                                    if let Some(msg) = props_panel.message.take() {
                                        actions.push(Action::Toast(msg));
                                    }
                                    if let Some((old, new)) = props_panel.pending_rename_all.take()
                                    {
                                        actions.push(Action::RenameProperty(old, new));
                                    }
                                    // 型を変えた: .obsidian/types.json に書く
                                    if let Some((key, ty)) = props_panel.pending_type.take() {
                                        if let Err(e) = vault.set_property_type(&key, ty) {
                                            actions.push(Action::Toast(format!(
                                                "型を保存できません: {e:#}"
                                            )));
                                        }
                                        props_panel.forget_types();
                                    }
                                }
                                let background = ui.painter().add(egui::Shape::Noop);
                                if block_cursor {
                                    // ノーマルモードは下でブロック型のカーソルを描く
                                    ui.visuals_mut().text_cursor.stroke.width = 0.0;
                                }
                                let _t = crate::profile::span("editor.textedit");
                                let mut fixed = text.as_str();
                                let buffer: &mut dyn egui::TextBuffer =
                                    if read_only { &mut fixed } else { text };
                                let output = TextEdit::multiline(buffer)
                                    .id(id)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(30)
                                    .event_filter(egui::EventFilter {
                                        tab: true,
                                        horizontal_arrows: true,
                                        vertical_arrows: true,
                                        // Vimでは Esc でノーマルモードに戻るので、フォーカスを手放さない
                                        escape: vim_on,
                                    })
                                    .layouter(&mut layouter)
                                    .show(ui);
                                (output, background)
                            })
                            .inner
                        })
                        .inner
                    })
                    .inner;
                if let Some(ccursor) = scroll_to {
                    let rect = output.galley.pos_from_cursor(ccursor);
                    let rect = rect
                        .translate(output.galley_pos.to_vec2())
                        .expand2(egui::vec2(0.0, 60.0));
                    ui.scroll_to_rect(rect, Some(Align::Center));
                }
                (output, background, ui.painter().clone())
            })
            .inner;
        if let Some(new) = props_changed {
            // プロパティ欄での変更。本文側のカーソルは、frontmatterの長さの変化だけずらす
            let delta = new.len() as isize - tab.text.len() as isize;
            let cursor = (tab.cursor as isize + delta).clamp(0, new.len() as isize) as usize;
            let cursor = (0..=cursor)
                .rev()
                .find(|&c| new.is_char_boundary(c))
                .unwrap_or(0);
            replace_text_undoable(&ctx, tab, new, cursor..cursor);
        }
        if pending.get() {
            tab.layouts.entry(pane).or_default().stale = true;
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if live && response_focus(&output) && span(output.cursor_range) != cursor {
            ctx.request_repaint();
        }

        // ---- 装飾の上描き ----
        let clip = painter.clip_rect();
        let origin = output.galley_pos.to_vec2();
        let left = output.galley_pos.x;
        // 右端はエディタ自身の幅で決める（分割表示で隣の列にはみ出さないように）
        let right = output.response.response.rect.right().max(left + 40.0);
        // 装飾の位置は、行の表から二分探索で引く（pos_from_cursor は先頭から順にたどるので、長いノートで遅い）
        let rows = editor::RowIndex::new(&output.galley);
        let row = |ch: usize| rows.pos(&output.galley, ch).translate(origin);
        let mut behind = Vec::new();
        let mut toggle = None;
        let mut fold_toggle = None;
        let mut heading_toggle = None;
        let mut relayout = false;
        // 整形して見せている表は、元の文字と場所が合わない。押したセルを覚えておき、
        // 離したときにそのセルへカーソルを置く
        let pressed = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()));
        let mut pressed_cell = None;
        let _deco_t = crate::profile::span("editor.paint_decos");
        let decos = tab.layouts.get(&pane).map_or(&[][..], |l| l.blocks.decos());
        for deco in decos {
            let (a, b) = (row(deco.chars.start), row(deco.chars.end));
            if b.bottom() < clip.top() || a.top() > clip.bottom() {
                continue;
            }
            let span = egui::Rect::from_min_max(
                a.left_top(),
                egui::pos2(b.right().max(a.left()), a.bottom()),
            );
            match &deco.kind {
                editor::DecoKind::Code => {
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(left - 10.0, a.top() - 3.0),
                        egui::pos2(right + 10.0, b.bottom() + 3.0),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 0.0, colors.code_bg));
                }
                editor::DecoKind::Heading => {
                    let near = egui::Rect::from_min_max(
                        egui::pos2(left - 22.0, a.top()),
                        egui::pos2(right, b.bottom()),
                    );
                    let near = ui.rect_contains_pointer(near.intersect(clip));
                    if !near && tab.folds.hidden().is_empty() {
                        continue;
                    }
                    let line = editor::byte_of_char(&tab.text, deco.chars.start);
                    let closed = tab.folds.is_closed(line);
                    if closed {
                        painter.text(
                            egui::pos2(b.right() + 6.0, b.center().y),
                            Align2::LEFT_CENTER,
                            "…",
                            egui::FontId::new(size, egui::FontFamily::Proportional),
                            colors.dim,
                        );
                    }
                    // 開いている見出しの三角は、その行を指しているときだけ見せる
                    if closed || (near && fold::foldable(&tab.text, line)) {
                        let c = egui::pos2(left - 12.0, a.center().y);
                        let hit = id.with(("fold-heading", line));
                        if fold_arrow(ui, &painter, hit, c, size, !closed, colors.dim) {
                            heading_toggle = Some(line);
                        }
                    }
                }
                editor::DecoKind::Bullet => {
                    painter.circle_filled(span.center(), size * 0.17, colors.dim);
                }
                editor::DecoKind::Quote => {
                    let x = left + 2.0;
                    let stroke = egui::Stroke::new(3.0, colors.dim.gamma_multiply(0.7));
                    painter
                        .line_segment([egui::pos2(x, a.top()), egui::pos2(x, b.bottom())], stroke);
                }
                editor::DecoKind::Rule => {
                    let y = a.center().y;
                    let stroke = egui::Stroke::new(1.0, colors.dim.gamma_multiply(0.7));
                    painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
                }
                editor::DecoKind::Checkbox(status) => {
                    let side = size * 0.95;
                    let rect = egui::Rect::from_center_size(span.center(), egui::vec2(side, side));
                    let (c, u) = (rect.center(), side * 0.5);
                    let mark = egui::Stroke::new(1.8, colors.code_bg);
                    match status {
                        ' ' => {
                            let stroke = egui::Stroke::new(1.3, colors.dim);
                            painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                        }
                        'x' | 'X' => {
                            painter.rect_filled(rect, 3.0, colors.accent);
                            let points = vec![
                                c + egui::vec2(-0.5 * u, 0.0),
                                c + egui::vec2(-0.12 * u, 0.4 * u),
                                c + egui::vec2(0.55 * u, -0.4 * u),
                            ];
                            painter.add(egui::Shape::line(points, mark));
                        }
                        // 進行中: 左半分を塗る
                        '/' => {
                            let stroke = egui::Stroke::new(1.3, colors.accent);
                            painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                            let half =
                                egui::Rect::from_min_max(rect.min, egui::pos2(c.x, rect.max.y));
                            painter.rect_filled(
                                half,
                                egui::CornerRadius {
                                    nw: 3,
                                    sw: 3,
                                    ne: 0,
                                    se: 0,
                                },
                                colors.accent,
                            );
                        }
                        // 取り消し: 横線
                        '-' => {
                            painter.rect_filled(rect, 3.0, colors.dim);
                            painter.line_segment(
                                [c + egui::vec2(-0.5 * u, 0.0), c + egui::vec2(0.5 * u, 0.0)],
                                mark,
                            );
                        }
                        // そのほか（`>` `!` `?` など）は、その文字を描く
                        other => {
                            painter.rect_filled(rect, 3.0, colors.accent.gamma_multiply(0.75));
                            painter.text(
                                c,
                                Align2::CENTER_CENTER,
                                other.to_string(),
                                egui::FontId::new(size * 0.75, fonts::bold()),
                                colors.code_bg,
                            );
                        }
                    }
                    // クリックで切り替える（カーソルは動かさない）
                    if clip.contains_rect(rect) {
                        let hit = ui.interact(
                            rect.expand(2.0),
                            id.with(("checkbox", deco.chars.start)),
                            egui::Sense::click(),
                        );
                        if hit.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let label = match status {
                            ' ' => "クリックで完了にする",
                            _ => "クリックで未完了に戻す",
                        };
                        if hit.on_hover_text(label).clicked() {
                            // Obsidian と同じく、未完了なら完了に、それ以外の状態なら未完了に戻す
                            let next = if *status == ' ' { 'x' } else { ' ' };
                            toggle = Some((deco.chars.start + 1, next));
                        }
                    }
                }
                editor::DecoKind::Table(rows) => {
                    let pad = egui::vec2(10.0, 0.0);
                    let cells: Vec<Vec<_>> = rows
                        .iter()
                        .enumerate()
                        .map(|(r, table_row)| {
                            let color = if r == 0 { colors.heading } else { colors.text };
                            table_row
                                .cells
                                .iter()
                                .map(|c| {
                                    let job = editor::inline_job(c, size, &colors, color);
                                    ctx.fonts_mut(|f| f.layout_job(job))
                                })
                                .collect()
                        })
                        .collect();
                    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
                    let mut xs = vec![left];
                    for col in 0..columns {
                        let widest = cells
                            .iter()
                            .filter_map(|r| r.get(col))
                            .map(|g| g.size().x)
                            .fold(24.0, f32::max);
                        xs.push(xs[col] + widest + pad.x * 2.0);
                    }
                    let table_right = xs[columns];
                    let line = egui::Stroke::new(1.0, colors.dim.gamma_multiply(0.5));
                    for (r, (table_row, galleys)) in rows.iter().zip(&cells).enumerate() {
                        let top = row(table_row.chars.start).top();
                        // 見出し行は、畳んだ区切り行の高さも含めて次の行の上端までとする
                        let bottom = match rows.get(r + 1).filter(|_| r == 0) {
                            Some(next) => row(next.chars.start).top(),
                            None => row(table_row.chars.end).bottom(),
                        };
                        if r == 0 {
                            let header = egui::Rect::from_min_max(
                                egui::pos2(left, top),
                                egui::pos2(table_right, bottom),
                            );
                            painter.rect_filled(header, 0.0, colors.code_bg);
                            painter.hline(left..=table_right, top, line);
                        }
                        for (col, galley) in galleys.iter().enumerate() {
                            let y = (top + bottom - galley.size().y) * 0.5;
                            painter.galley(
                                egui::pos2(xs[col] + pad.x, y),
                                galley.clone(),
                                colors.text,
                            );
                        }
                        painter.hline(left..=table_right, bottom, line);
                        if let Some(p) = pressed.flatten().filter(|p| {
                            clip.contains(*p)
                                && (top..bottom).contains(&p.y)
                                && (left..table_right).contains(&p.x)
                        }) {
                            let col = xs.partition_point(|x| *x <= p.x).saturating_sub(1);
                            let line = editor::byte_of_char(&tab.text, table_row.chars.start);
                            pressed_cell = Some(table::cell(&tab.text, line, col));
                        }
                    }
                    for x in &xs {
                        painter.vline(*x, a.top()..=b.bottom(), line);
                    }
                }
                editor::DecoKind::Callout {
                    color,
                    first,
                    label,
                    fold,
                } => {
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(left - 8.0, a.top() - if *first { 3.0 } else { 0.0 }),
                        egui::pos2(right + 8.0, b.bottom()),
                    );
                    behind.push(egui::Shape::rect_filled(
                        rect,
                        0.0,
                        color.gamma_multiply(0.13),
                    ));
                    let bar =
                        egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height()));
                    behind.push(egui::Shape::rect_filled(bar, 0.0, *color));
                    if let Some((text, at)) = label {
                        painter.text(
                            row(*at).left_center(),
                            Align2::LEFT_CENTER,
                            text,
                            egui::FontId::new(size, fonts::bold()),
                            *color,
                        );
                    }
                    // 折りたためるコールアウトは、右端の三角で開閉する（カーソルは動かさない）
                    if let Some((line, open)) = fold {
                        let c = egui::pos2(right - 6.0, a.center().y);
                        let hit = fold_arrow(
                            ui,
                            &painter,
                            id.with(("fold", *line)),
                            c,
                            size,
                            *open,
                            *color,
                        );
                        if hit {
                            fold_toggle = Some((*line, !*open));
                        }
                    }
                }
                editor::DecoKind::Audio(target) => {
                    let top = a.top() + editor::line_height(size) + 4.0;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2((right - left).clamp(80.0, 460.0), editor::AUDIO_HEIGHT),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 16.0, colors.code_bg));
                    let file = vault.resolve_file(target, &tab.path).map(str::to_string);
                    let playing = player
                        .as_ref()
                        .filter(|p| Some(&p.path) == file.as_ref() && !p.finished());
                    // 再生 / 停止のボタン（文字ではなく図形で描く）
                    let c = egui::pos2(rect.left() + 16.0, rect.center().y);
                    let r = 6.0;
                    let mark = if file.is_none() {
                        colors.dim
                    } else {
                        colors.accent
                    };
                    if playing.is_some() {
                        painter.rect_filled(
                            egui::Rect::from_center_size(c, egui::vec2(r * 1.6, r * 1.6)),
                            1.0,
                            mark,
                        );
                    } else {
                        painter.add(egui::Shape::convex_polygon(
                            vec![
                                c + egui::vec2(-r * 0.7, -r),
                                c + egui::vec2(-r * 0.7, r),
                                c + egui::vec2(r, 0.0),
                            ],
                            mark,
                            egui::Stroke::NONE,
                        ));
                    }
                    let name = file_name(file.as_deref().unwrap_or(target)).to_string();
                    let label = match (&file, playing) {
                        (None, _) => format!("{name}（見つかりません）"),
                        (_, Some(p)) => format!("{name}   {}", p.progress_label()),
                        _ => name,
                    };
                    painter.with_clip_rect(rect.intersect(clip)).text(
                        egui::pos2(rect.left() + 32.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        egui::FontId::proportional(size * 0.9),
                        colors.text,
                    );
                    if let Some(p) = playing {
                        // 進み具合の細い線
                        let frac = p.fraction();
                        let track = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 32.0, rect.bottom() - 5.0),
                            egui::pos2(rect.right() - 16.0, rect.bottom() - 3.0),
                        );
                        painter.rect_filled(track, 1.0, colors.dim.gamma_multiply(0.4));
                        let mut done = track;
                        done.set_right(track.left() + track.width() * frac);
                        painter.rect_filled(done, 1.0, colors.accent);
                        ctx.request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    if let Some(file) = file.filter(|_| clip.intersects(rect)) {
                        let hit = ui.interact(
                            rect,
                            id.with(("audio", deco.chars.start)),
                            egui::Sense::click(),
                        );
                        if hit.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if hit
                            .on_hover_text(if playing.is_some() {
                                "止める"
                            } else {
                                "再生する"
                            })
                            .clicked()
                        {
                            actions.push(Action::PlayAudio(file));
                        }
                    }
                }
                editor::DecoKind::NoteEmbed(target) => {
                    let heading = hover::split_target(target).1;
                    let Some(path) = hover::embed_path(vault, target, &tab.path) else {
                        continue;
                    };
                    let key = embed_key(&path, heading);
                    let reserved = embed_heights.get(&key).copied().unwrap_or(EMBED_ESTIMATE);
                    let top = a.top() + editor::line_height(size) + 4.0;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2((right - left).max(80.0), reserved),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 4.0, colors.code_bg));
                    let bar =
                        egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height()));
                    behind.push(egui::Shape::rect_filled(bar, 0.0, colors.accent));
                    let inner = rect.shrink2(egui::vec2(14.0, 8.0));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                inner.min,
                                egui::vec2(inner.width(), f32::INFINITY),
                            ))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(rect.intersect(clip));
                    hover::embed_ui(&mut child, vault, embed_cache, &path, heading);
                    // 実際の高さを覚え、確保した場所と違えば組版をやり直す
                    let used = (child.min_rect().height() + 16.0).min(EMBED_MAX);
                    if (used - reserved).abs() > 1.0 {
                        embed_heights.insert(key, used);
                        relayout = true;
                        ctx.request_repaint();
                    }
                }
                editor::DecoKind::Query(query) => {
                    // 結果は索引が変わるか日付が変わったときだけ作り直す
                    let today = chrono::Local::now().date_naive();
                    let fresh = query_results
                        .get(query)
                        .is_some_and(|(g, d, _)| *g == *generation && *d == today);
                    if !fresh {
                        // リンクをプレビューと同じ形にする
                        let md = preview::to_preview(
                            &preview::render_query(query, vault, today),
                            &tab.path,
                            vault,
                        );
                        query_results.insert(query.clone(), (*generation, today, md));
                    }
                    let Some((_, _, md)) = query_results.get(query) else {
                        continue;
                    };
                    let key = query_key(query);
                    let reserved = query_heights.get(&key).copied().unwrap_or(EMBED_ESTIMATE);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, a.top() + 2.0),
                        egui::vec2((right - left).max(80.0), reserved),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 4.0, colors.code_bg));
                    let inner = rect.shrink2(egui::vec2(14.0, 8.0));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                inner.min,
                                egui::vec2(inner.width(), f32::INFINITY),
                            ))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(rect.intersect(clip));
                    CommonMarkViewer::new()
                        .max_image_width(Some(inner.width().max(80.0) as usize))
                        .show_with_id(
                            egui::Id::unique(("query", &tab.path, query)),
                            &mut child,
                            embed_cache,
                            md,
                        );
                    let used = (child.min_rect().height() + 16.0).min(EMBED_MAX);
                    if (used - reserved).abs() > 1.0 {
                        query_heights.insert(key, used);
                        relayout = true;
                        ctx.request_repaint();
                    }
                }
                editor::DecoKind::Math { tex, display } => {
                    let m = math_view::layout(
                        &ctx,
                        tex,
                        math_font(size, *display),
                        *display,
                        colors.text,
                    );
                    let (x, center) = if *display {
                        (
                            (left + right) / 2.0 - m.w / 2.0,
                            (a.top() + b.bottom()) / 2.0,
                        )
                    } else {
                        // 確保した字間の右端から数式の幅だけ戻る（字間が文字の前後どちらに付いても合う）
                        (b.left() - m.w, a.center().y)
                    };
                    // 上下の中心を、確保した場所の中心にそろえる
                    let baseline = center + (m.asc - m.desc) / 2.0;
                    m.paint(&painter, egui::pos2(x, baseline), colors.text);
                }
                editor::DecoKind::InlineImage(target, shown) => {
                    if let Some((texture, _)) = load_image(target) {
                        // 確保した字間の右端から幅だけ戻り、行の下端にそろえる
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(b.left() - shown.x - 2.0, a.bottom() - shown.y - 2.0),
                            *shown,
                        );
                        let uv =
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        painter.image(texture, rect, uv, egui::Color32::WHITE);
                    }
                }
                editor::DecoKind::Image(target) => {
                    if let Some((texture, image_size)) = load_image(target) {
                        let top = a.top() + editor::line_height(size) + 4.0;
                        let rect = egui::Rect::from_min_size(egui::pos2(left, top), image_size);
                        let uv =
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        painter.image(texture, rect, uv, egui::Color32::WHITE);
                    }
                }
            }
        }
        painter.set(background, egui::Shape::Vec(behind));
        if let Some(line) = heading_toggle {
            tab.folds.apply(&tab.text, line, fold::Op::Toggle);
            // 隠れる所にあったカーソルは、見出しの行の終わりへ
            let cursor = tab.cursor.min(tab.text.len());
            if tab.folds.skip(&tab.text, cursor, cursor, false).is_some() {
                let end = tab.text[line..].lines().next().map_or(0, str::len);
                tab.place_cursor = Some(line + end);
                tab.cursor = line + end;
            }
            ctx.request_repaint();
        }
        if let Some((line, open)) = fold_toggle {
            callout_folds.insert((tab.path.clone(), line), open);
            relayout = true;
            ctx.request_repaint();
        }
        if relayout {
            tab.relayout();
        }

        if block_cursor && output.response.response.has_focus() {
            // ノーマルモードではIMEを止める（日本語入力のままでもキーがコマンドとして届くように）
            ctx.output_mut(|o| o.ime = None);
            if let Some(r) = output.cursor_range {
                let (p, s) = (r.primary.index.0, r.secondary.index.0);
                let (pb, sb) = (
                    editor::byte_of_char(&tab.text, p),
                    editor::byte_of_char(&tab.text, s),
                );
                if vim_state.helix {
                    // Helix風: エンジンが置いた選択から変わったとき（マウスで選んだ / クリックした）だけ取り込む
                    let unchanged = vim_state.synced.filter(|&(p, s, _)| (p, s) == (pb, sb));
                    if let Some((_, _, head)) = unchanged {
                        // ブロックカーソルは選択の頭に描く
                        tab.cursor = head;
                    } else if vim_state.mode != vim::Mode::Insert {
                        let (anchor, head) = if p == s {
                            let c = vim::clamp_normal(&tab.text, pb);
                            (c, c)
                        } else if pb > sb {
                            let head =
                                pb - tab.text[..pb].chars().next_back().map_or(0, char::len_utf8);
                            (sb, head)
                        } else {
                            let anchor =
                                sb - tab.text[..sb].chars().next_back().map_or(0, char::len_utf8);
                            (anchor, pb)
                        };
                        vim_state.anchor = anchor;
                        vim_state.clear_extra();
                        tab.cursor = head;
                        vim_state.synced = Some((pb, sb, head));
                    }
                } else if vim_state.mode == vim::Mode::Normal && p != s {
                    // マウスで範囲を選んだらビジュアルモードにする
                    vim_state.mode = vim::Mode::Visual;
                    vim_state.anchor = sb;
                    tab.cursor = if pb > sb {
                        pb - tab.text[..pb].chars().next_back().map_or(0, char::len_utf8)
                    } else {
                        pb
                    };
                } else if vim_state.mode == vim::Mode::Normal {
                    let clamped = vim::clamp_normal(&tab.text, pb);
                    if clamped != pb {
                        let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                        state
                            .cursor
                            .set_char_range(Some(CCursorRange::one(CCursor::new(
                                editor::char_of_byte(&tab.text, clamped),
                            ))));
                        state.store(&ctx, id);
                        tab.cursor = clamped;
                    }
                }
            }
            let c = editor::char_of_byte(&tab.text, tab.cursor.min(tab.text.len()));
            let here = row(c);
            let after = row(c + 1);
            let width = if tab.text[tab.cursor.min(tab.text.len())..].starts_with('\n')
                || tab.cursor >= tab.text.len()
                || (after.top() - here.top()).abs() > 1.0
            {
                size * 0.55
            } else {
                (after.left() - here.left()).max(2.0)
            };
            let rect = egui::Rect::from_min_size(here.left_top(), egui::vec2(width, here.height()));
            painter.rect_filled(rect, 1.0, colors.accent.gamma_multiply(0.45));
            // 矩形選択と Helix のほかの選択（エディタの選択では表せないので、ここで塗る）
            let mut blocks = vim_state.block_ranges(&tab.text, tab.cursor);
            let extras = vim_state.extra_selections(&tab.text);
            blocks.extend(extras.iter().map(|(r, _)| *r));
            blocks.sort();
            // ほかの選択の頭にも、ブロック型のカーソルを描く
            for &(_, head) in &extras {
                let c = editor::char_of_byte(&tab.text, head);
                let (here, after) = (row(c), row(c + 1));
                let width = if (after.top() - here.top()).abs() > 1.0 {
                    size * 0.55
                } else {
                    (after.left() - here.left()).max(2.0)
                };
                let rect =
                    egui::Rect::from_min_size(here.left_top(), egui::vec2(width, here.height()));
                painter.rect_filled(rect, 1.0, colors.accent.gamma_multiply(0.45));
            }
            let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.6);
            let (mut last_byte, mut last_char) = (0, 0);
            for (a, b) in blocks {
                let ca = last_char + tab.text[last_byte..a].chars().count();
                let cb = ca + tab.text[a..b].chars().count();
                (last_byte, last_char) = (b, cb);
                for ch in ca..cb {
                    let (here, after) = (row(ch), row(ch + 1));
                    let width = if (after.top() - here.top()).abs() > 1.0 {
                        size * 0.55
                    } else {
                        (after.left() - here.left()).max(2.0)
                    };
                    let rect = egui::Rect::from_min_size(
                        here.left_top(),
                        egui::vec2(width, here.height()),
                    );
                    painter.rect_filled(rect, 0.0, fill);
                }
            }
        }
        if let Some((ch, _next)) = toggle {
            let byte = editor::byte_of_char(&tab.text, ch);
            // 完了日や繰り返しの次の回も付ける（core::task::toggle。状態の切り替え方は Obsidian と同じ）
            let line = tab.text[..byte].matches('\n').count();
            if let Some(new) = robsidian_core::task::toggle(&tab.text, line) {
                // Ctrl+Zで戻せるよう、変更前の状態をTextEditの履歴に積む
                let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                let range = state.cursor.char_range().unwrap_or_default();
                let mut undoer = state.undoer();
                undoer.add_undo(&(range, tab.text.clone()));
                state.set_undoer(undoer);
                state.store(&ctx, id);
                tab.text = new;
                // チェックボックスのクリックでエディタのフォーカスが外れないようにする
                ctx.memory_mut(|m| m.request_focus(id));
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
                tab.version += 1;
            }
        }

        let response = &output.response.response;
        if response.changed() {
            tab.dirty = true;
            tab.edited_at = Some(Instant::now());
            tab.version += 1;
            // 行頭か空白の直後に `/` を入力したら、コマンドパレットを開く（スラッシュコマンド）
            let typed_slash = ctx.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Text(t) if t == "/"))
            });
            if typed_slash
                && cfg.features.slash_commands
                && !(vim_on && vim_state.mode != vim::Mode::Insert)
            {
                if let Some(c) = output.cursor_range.map(|r| r.primary.index.0) {
                    let at = editor::byte_of_char(&tab.text, c);
                    if at > 0 && tab.text[..at].ends_with('/') {
                        let before = tab.text[..at - 1].chars().next_back();
                        if before.is_none_or(char::is_whitespace) {
                            actions.push(Action::Slash(tab.path.clone(), at - 1));
                        }
                    }
                }
            }
        }
        let cursor_char = output.cursor_range.map(|r| r.primary.index.0);
        if let Some(c) = cursor_char {
            let from = tab.cursor;
            tab.cursor = editor::byte_of_char(&tab.text, c);
            // 矢印で畳んだ見出しの中に入ったら、飛び越す。書き込みで入ったら、開く
            // （次の描画の前に、上の「開く」が効く）
            let pressed = |keys: &[Key]| ctx.input(|i| keys.iter().any(|&k| i.key_pressed(k)));
            let vertical = pressed(&[Key::ArrowDown, Key::ArrowUp, Key::PageDown, Key::PageUp]);
            let step = vertical || pressed(&[Key::ArrowLeft, Key::ArrowRight]);
            if let Some(to) = tab.folds.skip(&tab.text, from, tab.cursor, vertical) {
                if step {
                    let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                    let primary = CCursor::new(editor::char_of_byte(&tab.text, to));
                    let range = state.cursor.char_range().unwrap_or_default();
                    let range =
                        if range.primary == range.secondary || !ctx.input(|i| i.modifiers.shift) {
                            CCursorRange::one(primary)
                        } else {
                            CCursorRange { primary, ..range }
                        };
                    state.cursor.set_char_range(Some(range));
                    state.store(&ctx, id);
                    tab.cursor = to;
                }
                ctx.request_repaint();
            }
        }
        // 埋め込みの中のリンクのクリックを横取りしてノートを開く
        ctx.output_mut(|out| {
            out.commands.retain(|cmd| {
                if let egui::OutputCommand::OpenUrl(open) = cmd {
                    if let Some(target) = preview::decode_link(&open.url) {
                        actions.push(Action::FollowLink {
                            target,
                            from: tab.path.clone(),
                        });
                        return false;
                    }
                }
                true
            });
        });
        // Ctrl+ホバーでリンク先を覗く
        if response.hovered() && ctx.input(|i| i.modifiers.command) {
            if let Some(pointer) = ctx.pointer_hover_pos() {
                let at = output.galley.cursor_from_pos(pointer - output.galley_pos);
                let byte = editor::byte_of_char(&tab.text, at.index.0);
                let target = editor::link_at(&tab.text, byte);
                let resolved = target.as_deref().and_then(|t| {
                    let (note, heading) = hover::split_target(t);
                    let path = if note.is_empty() {
                        Some(tab.path.as_str())
                    } else {
                        vault.resolve(note, &tab.path)
                    };
                    path.map(|p| (p.to_string(), heading.map(str::to_string)))
                });
                // ページプレビュー（オフなら、リンクの上でも中身は見せない）
                if let Some((path, heading)) = resolved.filter(|_| cfg.features.page_preview) {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    egui::Tooltip::always_open(
                        ctx.clone(),
                        ui.layer_id(),
                        id.with("hover"),
                        pointer,
                    )
                    .width(hover::WIDTH)
                    .show(|ui| {
                        hover::note_preview(ui, vault, hover_cache, &path, heading.as_deref())
                    });
                }
            }
        }
        // Ctrl+クリックでリンクを辿る
        if response.clicked() && ctx.input(|i| i.modifiers.command) {
            if let Some(target) = editor::follow_at(&tab.text, tab.cursor.min(tab.text.len())) {
                actions.push(Action::FollowLink {
                    target,
                    from: tab.path.clone(),
                });
            }
        }

        if pressed.is_some() {
            ctx.data_mut(|d| d.insert_temp(id.with("pressed-cell"), pressed_cell));
        }
        let cell = ctx
            .data(|d| d.get_temp::<Option<usize>>(id.with("pressed-cell")))
            .flatten()
            .filter(|&c| c <= tab.text.len() && tab.text.is_char_boundary(c));
        if let Some(cell) = cell.filter(|_| {
            response.clicked()
                && !response.double_clicked()
                && !response.triple_clicked()
                && ctx.input(|i| i.modifiers.is_none())
        }) {
            tab.place_cursor = Some(cell);
            tab.cursor = cell;
            ctx.request_repaint();
        }

        // ---- 右クリックのメニュー ----
        if response.secondary_clicked() {
            // 選択範囲の外なら、押した所にカーソルを移す（表の行と列は、カーソルの位置で決まる）
            if let Some(pointer) = response.interact_pointer_pos() {
                let at = output.galley.cursor_from_pos(pointer - output.galley_pos);
                let (a, b) = span(output.cursor_range).unwrap_or_default();
                if a == b || !(a..=b).contains(&at.index.0) {
                    let byte = cell.unwrap_or_else(|| editor::byte_of_char(&tab.text, at.index.0));
                    tab.place_cursor = Some(byte);
                    tab.cursor = byte;
                    ctx.request_repaint();
                }
                tab.focus = true;
            }
        }
        response.context_menu(|ui| {
            let at = tab.cursor.min(tab.text.len());
            let selected = span(output.cursor_range).is_some_and(|(a, b)| a != b);
            if let Some(action) = editor_menu(ui, &tab.text, at, selected, read_only) {
                tab.focus = true;
                actions.extend(action);
            }
        });

        // ---- `[[` 補完 ----
        let cursor = tab.cursor.min(tab.text.len());
        if accept {
            if let Some(c) = completion.take() {
                if let Some(item) = c.items.get(c.selected) {
                    let mut start = c.start.min(cursor);
                    let mut cursor = cursor;
                    let mut insert = item.insert.clone();
                    if let Some((path, line, label)) = &item.mark {
                        let same = *path == tab.path;
                        let text = if same {
                            tab.text.as_str()
                        } else {
                            vault.note(path).map_or("", |n| n.text.as_str())
                        };
                        if let Some(b) = find_block(text, *line, label) {
                            let new = b.new_id(text);
                            insert.push_str(&new);
                            if same {
                                // 同じノートなら、リンクと一緒に書く（元に戻すのも一度で済む）
                                let (at, mark) = b.add_id(text, &new);
                                tab.text.insert_str(at, &mark);
                                if at <= start {
                                    start += mark.len();
                                    cursor += mark.len();
                                }
                            } else {
                                actions.push(Action::MarkBlock {
                                    path: path.clone(),
                                    line: *line,
                                    text: label.clone(),
                                    id: new,
                                });
                            }
                        }
                    }
                    // リンクの補完は `]]` で閉じる。プラグインの補完は `trigger` と入力した語を置き換える
                    let close = if c.plugin.is_some() || tab.text[cursor..].starts_with("]]") {
                        ""
                    } else {
                        "]]"
                    };
                    tab.text
                        .replace_range(start..cursor, &format!("{insert}{close}"));
                    let new_cursor = start + insert.len() + if c.plugin.is_some() { 0 } else { 2 };
                    let ccursor = CCursor::new(editor::char_of_byte(&tab.text, new_cursor));
                    let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::one(ccursor)));
                    state.store(&ctx, id);
                    tab.cursor = new_cursor;
                    tab.dirty = true;
                    tab.edited_at = Some(Instant::now());
                    tab.version += 1;
                }
            }
            return;
        }
        let focused = response.has_focus() && cursor_char.is_some();
        let start = focused
            .then(|| editor::completion_start(&tab.text, cursor))
            .flatten();
        // リンクの補完でなければ、プラグインの補完（`trigger` の文字の後の語）
        let plugin_start = (start.is_none() && focused)
            .then(|| {
                plugins.list.iter().find_map(|p| {
                    if crate::plugins::usable(cfg, vault.root(), p) != crate::plugins::Usable::Yes {
                        return None;
                    }
                    p.manifest.completion.iter().find_map(|c| {
                        let t = c.trigger.chars().next()?;
                        let at = editor::trigger_start(&tab.text, cursor, t)?;
                        let prefix = &tab.text[at + t.len_utf8()..cursor];
                        (prefix.chars().count() >= c.min_chars)
                            .then(|| (p.id.clone(), c.id.clone(), at, prefix.to_string()))
                    })
                })
            })
            .flatten();
        let plugin_at = plugin_start.as_ref().map(|p| p.2);
        if let Some((plugin, cid, at, prefix)) = plugin_start {
            if Some(at) == *completion_dismissed {
                *completion = None;
                return;
            }
            let same = completion.as_ref().is_some_and(|c| {
                c.plugin.as_ref() == Some(&plugin) && c.start == at && c.query == prefix
            });
            if !same {
                // 前の候補は、返事が来るまで残す（入力のたびにちらつかないように）
                let items = completion
                    .take()
                    .filter(|c| c.plugin.as_ref() == Some(&plugin) && c.start == at)
                    .map(|c| c.items)
                    .unwrap_or_default();
                let line = tab.text[..cursor].matches('\n').count() + 1;
                actions.push(Action::PluginComplete {
                    plugin: plugin.clone(),
                    id: cid,
                    path: tab.path.clone(),
                    start: at,
                    prefix: prefix.clone(),
                    line,
                });
                *completion = Some(Completion {
                    start: at,
                    query: prefix,
                    items,
                    selected: 0,
                    plugin: Some(plugin),
                });
            }
        }
        let from_plugin = start.is_none() && plugin_at.is_some();
        let start = start.or(plugin_at);
        let Some(start) = start.filter(|s| Some(*s) != *completion_dismissed) else {
            if start.is_none() {
                *completion_dismissed = None;
            }
            *completion = None;
            return;
        };
        let query = &tab.text[start..cursor];
        if !from_plugin
            && completion
                .as_ref()
                .is_none_or(|c| c.plugin.is_some() || c.start != start || c.query != query)
        {
            let items = match query.split_once('#') {
                // `[[ノート#見出し` → そのノートの見出しを候補にする（`[[#見出し` は同じノート）
                Some((note, heading)) => {
                    let target = if note.trim().is_empty() {
                        Some(tab.path.as_str())
                    } else {
                        vault.resolve(note, &tab.path)
                    };
                    let same = target == Some(tab.path.as_str());
                    let text = if same {
                        Some(tab.text.as_str())
                    } else {
                        target.and_then(|p| vault.note(p)).map(|n| n.text.as_str())
                    };
                    let want = heading.trim().to_lowercase();
                    if let (Some(want), Some(text), Some(path)) =
                        (want.strip_prefix('^'), text, target)
                    {
                        // `[[ノート#^` → ブロック。いま書いている行は出さない
                        let here = same.then(|| tab.text[..cursor].matches('\n').count());
                        block_items(text, path, note, want, here)
                    } else {
                        text.map(|t| parse::parse(t).headings)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|h| h.text.to_lowercase().contains(&want))
                            .take(20)
                            .map(|h| {
                                let shown =
                                    format!("{}{}", "  ".repeat(usize::from(h.level) - 1), h.text);
                                let insert = format!("{note}#{}", h.text);
                                CompletionItem {
                                    label: insert.clone(),
                                    insert,
                                    detail: shown,
                                    mark: None,
                                }
                            })
                            .collect()
                    }
                }
                None => search::fuzzy(vault, query, 8)
                    .into_iter()
                    .filter(|p| *p != tab.path)
                    .map(|path| {
                        let full = path.strip_suffix(".md").unwrap_or(&path);
                        let name = file_name(full);
                        // 同名ノートがあって名前だけでは別のノートに解決される場合はパスで書く
                        let unique = vault.resolve(name, &tab.path) == Some(path.as_str());
                        let insert = if unique { name } else { full }.to_string();
                        CompletionItem {
                            label: insert.clone(),
                            insert,
                            detail: path.clone(),
                            mark: None,
                        }
                    })
                    .collect(),
            };
            *completion = Some(Completion {
                start,
                query: query.to_string(),
                items,
                selected: 0,
                plugin: None,
            });
        }
        let Some(c) = completion.as_mut().filter(|c| !c.items.is_empty()) else {
            return;
        };
        let cursor_rect = output
            .galley
            .pos_from_cursor(CCursor::new(cursor_char.unwrap_or(0)))
            .translate(output.galley_pos.to_vec2());
        let mut clicked = None;
        egui::Area::new(id.with("completion"))
            .order(egui::Order::Foreground)
            .fixed_pos(cursor_rect.left_bottom() + egui::vec2(0.0, 4.0))
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(260.0);
                    for (i, item) in c.items.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let mut row = ui.selectable_label(i == c.selected, &item.label);
                            if c.plugin.is_some() {
                                // プラグインの候補は説明を横に出す
                                if !item.detail.is_empty() {
                                    ui.weak(&item.detail);
                                }
                            } else if !item.detail.is_empty() {
                                row = row.on_hover_text(&item.detail);
                            }
                            if row.clicked() {
                                clicked = Some(i);
                            }
                        });
                    }
                    ui.weak(RichText::new("↑↓ 選択  Enter 決定  Esc 閉じる").small());
                });
            });
        if let Some(i) = clicked {
            // クリックで選んだ場合は、次フレームでEnterと同じ経路を通す
            c.selected = i;
            ctx.memory_mut(|m| m.request_focus(id));
            ctx.input_mut(|input| {
                input.events.push(egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            });
            ctx.request_repaint();
        }
    }

    fn preview_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Self {
            tabs,
            vault,
            md_cache,
            generation,
            active,
            cfg,
            mermaid,
            hover_cache,
            plugins,
            ..
        } = self;
        let (Some(tab), Some(vault)) = (tabs.get_mut(*active), vault.as_ref()) else {
            return;
        };
        if tab
            .preview
            .as_ref()
            .is_none_or(|(v, g, _)| (*v, *g) != (tab.version, *generation))
        {
            let src = preview::to_preview(&tab.text, &tab.path, vault);
            let src = mermaid_images(&src, vault.root(), mermaid, cfg, ui.ctx());
            // プラグインが描くコードブロック（結果が来たら、もう一度ここを通る）
            let src = plugins.render_blocks(&src, cfg, vault.root(), &tab.path, ui.ctx());
            tab.preview = Some((tab.version, *generation, src));
        }
        let Some((_, _, src)) = &tab.preview else {
            return;
        };
        // チェックボックスのクリックを受けるため、描画用の複製を渡す（変化したら元のノートに反映する）
        let mut rendered = src.clone();
        ScrollArea::vertical()
            .id_salt(("preview-scroll", &tab.path, PANE.with(std::cell::Cell::get)))
            .auto_shrink(false)
            .show(ui, |ui| {
                let side = side_margin(ui.available_width(), cfg);
                ui.add_space(12.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - side).max(80.0));
                        let width = ui.available_width().max(100.0) as usize;
                        CommonMarkViewer::new()
                            .alerts(preview::alerts())
                            .render_math_fn(Some(&crate::math_view::show))
                            .max_image_width(Some(width))
                            .show_mut(ui, md_cache, &mut rendered);
                    });
                });
                ui.add_space(12.0);
            });
        // ページプレビュー: マウスが乗っているノートへのリンクの中身を見せる
        let hovered = md_cache.take_hovered_link();
        if let Some(target) = hovered
            .as_deref()
            .and_then(preview::decode_link)
            .filter(|_| cfg.features.page_preview)
        {
            let (note, heading) = hover::split_target(&target);
            let path = if note.is_empty() {
                Some(tab.path.clone())
            } else {
                vault.resolve(note, &tab.path).map(str::to_string)
            };
            if let (Some(path), Some(pointer)) = (path, ui.ctx().pointer_hover_pos()) {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    ui.layer_id(),
                    egui::Id::unique(("preview-hover", &tab.path)),
                    pointer,
                )
                .width(hover::WIDTH)
                .show(|ui| hover::note_preview(ui, vault, hover_cache, &path, heading));
            }
        }
        if rendered != *src {
            match preview::toggle_from_preview(&tab.text, src, &rendered) {
                Some(text) => {
                    let cursor = tab.cursor.min(text.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| text.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ui.ctx(), tab, text, cursor..cursor);
                }
                None => actions.push(Action::Toast(
                    "このチェックボックスは元のノートと対応づけられませんでした".into(),
                )),
            }
        }
        // プレビュー内のwikilinkクリックを横取りしてノートを開く
        ui.ctx().output_mut(|out| {
            out.commands.retain(|cmd| {
                if let egui::OutputCommand::OpenUrl(open) = cmd {
                    if let Some(target) = preview::decode_link(&open.url) {
                        actions.push(Action::FollowLink {
                            target,
                            from: tab.path.clone(),
                        });
                        return false;
                    }
                }
                true
            });
        });
    }

    fn palette_ui(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let current_path = self.tabs.get(self.active).map(|t| t.path.clone());
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        let mut close = false;
        let mut chosen = None;
        let (up, down, enter, shift_enter) = ctx.input_mut(|i| {
            close |= i.consume_key(Modifiers::NONE, Key::Escape);
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::SHIFT, Key::Enter),
            )
        });

        if p.computed_for.as_deref() != Some(p.query.as_str()) {
            p.items.clear();
            let q = p.query.trim();
            if matches!(
                p.mode,
                PaletteMode::InsertTemplate | PaletteMode::NewFromTemplate
            ) {
                if let Some(vault) = &self.vault {
                    let q = q.to_lowercase();
                    let hits = vault
                        .templates()
                        .into_iter()
                        .filter(|t| t.to_lowercase().contains(&q));
                    p.items
                        .extend(hits.map(|t| PaletteItem::Template(t.to_string())));
                }
            } else if matches!(p.mode, PaletteMode::Layouts | PaletteMode::DeleteLayout) {
                let q = q.to_lowercase();
                p.items.extend(
                    self.workspace
                        .layouts
                        .keys()
                        .filter(|n| n.to_lowercase().contains(&q))
                        .map(|n| PaletteItem::Layout(n.clone())),
                );
            } else if p.mode == PaletteMode::Commands {
                let q = q.to_lowercase();
                let features = self.cfg.features;
                let hits = COMMANDS.iter().enumerate().filter(|(_, c)| {
                    if !c.0.enabled(&features) {
                        return false;
                    }
                    // IMEをオフにしたまま英語でも引けるようにする。空白で区切った語がすべて含まれれば一致
                    let label = c.1.to_lowercase();
                    let keywords = c.0.keywords();
                    q.split_whitespace()
                        .all(|w| label.contains(w) || keywords.contains(w))
                });
                p.items.extend(hits.map(|(i, _)| PaletteItem::Cmd(i)));
                let user = self.user_cmds.list.iter().enumerate();
                let user = user.filter(|(_, c)| c.name.to_lowercase().contains(&q));
                p.items.extend(user.map(|(i, _)| PaletteItem::User(i)));
                for (pi, plugin) in self.plugins.list.iter().enumerate() {
                    for (ci, c) in plugin.manifest.command.iter().enumerate() {
                        // 英字でも引けるよう、プラグインとコマンドの id も含める
                        let label =
                            format!("{} {} {} {}", plugin.manifest.name, c.name, plugin.id, c.id)
                                .to_lowercase();
                        if q.split_whitespace().all(|w| label.contains(w)) {
                            p.items.push(PaletteItem::Plugin(pi, ci));
                        }
                    }
                }
            } else if let Some(vault) = &self.vault {
                let mut notes = search::fuzzy(vault, q, 30);
                if q.is_empty() {
                    // 入力前は「最近開いた順」を先に並べ、残りを更新日時順で続ける
                    let recent: Vec<String> = self
                        .workspace
                        .recent
                        .iter()
                        .filter(|r| vault.note(r).is_some())
                        .cloned()
                        .collect();
                    notes.retain(|n| !recent.contains(n));
                    notes.splice(0..0, recent);
                    notes.truncate(30);
                }
                let exact = notes.iter().any(|n| {
                    n.strip_suffix(".md")
                        .is_some_and(|s| s.eq_ignore_ascii_case(q))
                        || file_name(n)
                            .strip_suffix(".md")
                            .is_some_and(|s| s.eq_ignore_ascii_case(q))
                });
                if p.mode == PaletteMode::MergeTarget {
                    // 結合先の候補から、結合するノート自身は除く
                    notes.retain(|n| Some(n) != current_path.as_ref());
                }
                p.items.extend(notes.into_iter().map(PaletteItem::Note));
                if !q.is_empty() && !exact && p.mode == PaletteMode::Notes {
                    p.items.push(PaletteItem::Create(q.to_string()));
                }
            }
            p.selected = 0;
            p.computed_for = Some(p.query.clone());
        }
        let n = p.items.len();
        if n > 0 {
            if down {
                p.selected = (p.selected + 1) % n;
            }
            if up {
                p.selected = (p.selected + n - 1) % n;
            }
            if enter {
                chosen = Some(p.selected);
            }
        }
        // Shift+Enter: 候補があっても入力した名前で新規作成する
        let force_create =
            shift_enter && p.mode == PaletteMode::Notes && !p.query.trim().is_empty();

        let area = egui::Area::new(egui::Id::unique("palette"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_TOP, [0.0, 70.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(560.0);
                    let hint = match p.mode {
                        PaletteMode::Commands => "コマンドを検索…（英語でも可）",
                        PaletteMode::Notes => "ノート名を入力…（無ければEnterで新規作成）",
                        PaletteMode::InsertTemplate => "挿入するテンプレートを選ぶ…",
                        PaletteMode::NewFromTemplate => "新規ノートに使うテンプレートを選ぶ…",
                        PaletteMode::MergeTarget => {
                            "結合先のノートを選ぶ…（このノートの本文を末尾に足します）"
                        }
                        PaletteMode::Layouts => "開くワークスペースを選ぶ…",
                        PaletteMode::DeleteLayout => "削除するワークスペースを選ぶ…",
                    };
                    let edit = TextEdit::singleline(&mut p.query)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY);
                    ui.add(edit).request_focus();
                    ui.separator();
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        for (i, item) in p.items.iter().enumerate() {
                            let selected = i == p.selected;
                            let row = match item {
                                PaletteItem::Note(path) => {
                                    let full = path.strip_suffix(".md").unwrap_or(path);
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, file_name(full));
                                        ui.weak(parent_dir(full));
                                        r
                                    })
                                    .inner
                                }
                                PaletteItem::Layout(name) => {
                                    let tabs = self
                                        .workspace
                                        .layouts
                                        .get(name)
                                        .map_or(0, |l| l.tabs.len());
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, name.as_str());
                                        ui.weak(format!("{tabs}個のタブ"));
                                        r
                                    })
                                    .inner
                                }
                                PaletteItem::Template(path) => {
                                    let name = path.trim_end_matches(".md");
                                    ui.selectable_label(selected, file_name(name))
                                }
                                PaletteItem::Create(name) => ui
                                    .selectable_label(selected, format!("＋ 「{name}」を新規作成")),
                                PaletteItem::Cmd(ci) => {
                                    let (_, label, shortcut) = COMMANDS[*ci];
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, label);
                                        if let Some((mods, key)) = shortcut {
                                            ui.weak(ui.ctx().format_shortcut(
                                                &KeyboardShortcut::new(mods, key),
                                            ));
                                        }
                                        r
                                    })
                                    .inner
                                }
                                PaletteItem::Plugin(pi, ci) => {
                                    let plugin = &self.plugins.list[*pi];
                                    let cmd = &plugin.manifest.command[*ci];
                                    let key = self
                                        .plugins
                                        .keys
                                        .iter()
                                        .find(|(a, b, _)| a == pi && b == ci)
                                        .map(|(_, _, k)| *k);
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, &cmd.name);
                                        if let Some(k) = key {
                                            ui.weak(ui.ctx().format_shortcut(&k));
                                        }
                                        ui.weak(format!("プラグイン「{}」", plugin.manifest.name));
                                        r
                                    })
                                    .inner
                                }
                                PaletteItem::User(ui_idx) => {
                                    let cmd = &self.user_cmds.list[*ui_idx];
                                    let key = self.user_cmds.keys[*ui_idx];
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, &cmd.name);
                                        if let Some(k) = key {
                                            ui.weak(ui.ctx().format_shortcut(&k));
                                        }
                                        ui.weak("ユーザーコマンド");
                                        r
                                    })
                                    .inner
                                }
                            };
                            if selected && (up || down) {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                chosen = Some(i);
                            }
                        }
                        if p.items.is_empty() {
                            ui.weak("一致するものがありません");
                        }
                    });
                });
            });
        if area.response.clicked_elsewhere() {
            close = true;
        }

        if force_create {
            let name = p.query.trim().to_string();
            self.palette = None;
            self.create_and_open(&name);
        } else if let Some(i) = chosen {
            let Some(p) = self.palette.take() else { return };
            match &p.items[i] {
                PaletteItem::Note(path) if p.mode == PaletteMode::MergeTarget => {
                    if let Some(source) = current_path {
                        self.dialog = Some(Dialog::Merge {
                            source,
                            target: path.clone(),
                        });
                    }
                }
                PaletteItem::Note(path) => actions.push(Action::Open(path.clone(), None)),
                PaletteItem::Layout(name) if p.mode == PaletteMode::DeleteLayout => {
                    self.workspace.layouts.remove(name);
                    self.save_workspace();
                    self.toast(format!("ワークスペース「{name}」を削除しました"));
                }
                PaletteItem::Layout(name) => self.open_layout(name),
                PaletteItem::Template(path) if p.mode == PaletteMode::InsertTemplate => {
                    let title = self
                        .current()
                        .map(|t| t.title().to_string())
                        .unwrap_or_default();
                    let text = self
                        .vault
                        .as_ref()
                        .and_then(|v| v.render_template(path, &title));
                    if let Some(text) = text {
                        self.insert_at_cursor(&text);
                    }
                }
                PaletteItem::Template(path) => {
                    let dir = self
                        .current()
                        .map(|t| parent_dir(&t.path).to_string())
                        .unwrap_or_default();
                    self.dialog = Some(Dialog::NewNote {
                        dir,
                        name: String::new(),
                        template: Some(path.clone()),
                    });
                }
                PaletteItem::Create(name) => self.create_and_open(name),
                PaletteItem::Cmd(ci) => {
                    self.remove_slash(p.slash.as_ref());
                    actions.push(Action::Run(COMMANDS[*ci].0));
                }
                PaletteItem::User(i) => {
                    self.remove_slash(p.slash.as_ref());
                    actions.push(Action::RunUser(*i));
                }
                PaletteItem::Plugin(pi, ci) => {
                    self.remove_slash(p.slash.as_ref());
                    actions.push(Action::RunPlugin(*pi, *ci));
                }
            }
        } else if close {
            self.palette = None;
        }
    }

    /// スライド表示（全画面）。→ / Space / PageDown で次、← / PageUp で前、Home / End、Esc で終わる。
    fn slides_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some((path, index)) = self.slideshow.clone() else {
            return;
        };
        let text = match self.tabs.iter().find(|t| t.path == path) {
            Some(tab) => tab.text.clone(),
            None => self
                .vault
                .as_ref()
                .and_then(|v| v.note(&path))
                .map_or_else(String::new, |n| n.text.clone()),
        };
        let slides = robsidian_core::text::slides(&text);
        let mut exit = slides.is_empty();
        let last = slides.len().saturating_sub(1);
        let mut index = index.min(last);
        ctx.input_mut(|i| {
            let mut pressed = |k| i.consume_key(Modifiers::NONE, k);
            if pressed(Key::Escape) {
                exit = true;
            }
            if pressed(Key::ArrowRight)
                || pressed(Key::Space)
                || pressed(Key::PageDown)
                || pressed(Key::ArrowDown)
                || pressed(Key::Enter)
            {
                index = (index + 1).min(last);
            }
            if pressed(Key::ArrowLeft)
                || pressed(Key::PageUp)
                || pressed(Key::ArrowUp)
                || pressed(Key::Backspace)
            {
                index = index.saturating_sub(1);
            }
            if pressed(Key::Home) {
                index = 0;
            }
            if pressed(Key::End) {
                index = last;
            }
        });
        if exit {
            if slides.is_empty() {
                self.toast("スライドにする本文がありません");
            }
            self.slideshow = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            return;
        }
        self.slideshow = Some((path.clone(), index));
        let Some(vault) = self.vault.as_ref() else {
            return;
        };
        let md = preview::to_preview(&slides[index], &path, vault);
        let md_cache = &mut self.md_cache;
        let base = self.cfg.font_size;
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(48.0))
            .show(ui, |ui| {
                // 文字を大きくする
                ui.style_mut()
                    .text_styles
                    .iter_mut()
                    .for_each(|(style, font)| {
                        font.size = match style {
                            egui::TextStyle::Heading => base * 2.6,
                            egui::TextStyle::Small => base * 1.2,
                            _ => base * 1.7,
                        };
                    });
                let footer = 40.0;
                let height = (ui.available_height() - footer).max(100.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                    ScrollArea::vertical()
                        .id_salt(("slide", &path, index))
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            let side = ((ui.available_width() - 1100.0) / 2.0).max(0.0);
                            ui.horizontal_top(|ui| {
                                ui.add_space(side);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width() - side);
                                    let width = ui.available_width().max(100.0) as usize;
                                    CommonMarkViewer::new()
                                        .alerts(preview::alerts())
                                        .render_math_fn(Some(&crate::math_view::show))
                                        .max_image_width(Some(width))
                                        .show(ui, md_cache, &md);
                                });
                            });
                        });
                });
                ui.horizontal(|ui| {
                    if ui.button("◀").clicked() {
                        index = index.saturating_sub(1);
                    }
                    if ui.button("▶").clicked() {
                        index = (index + 1).min(last);
                    }
                    ui.weak(format!(
                        "{} / {}　←→ で移動・Esc で終了",
                        index + 1,
                        last + 1
                    ));
                });
            });
        if let Some(show) = self.slideshow.as_mut() {
            show.1 = index;
        }
    }

    /// 切り出しの準備: 選択範囲か、カーソルのある見出しの節を決めて、名前を聞くダイアログを出す。
    fn start_extract(&mut self, ctx: &egui::Context) {
        let Some(tab) = self.tabs.get(self.active) else {
            self.toast("切り出すノートを開いてください");
            return;
        };
        let sel = selection_bytes(ctx, tab);
        let (range, heading, name) = if !sel.is_empty() {
            let text = &tab.text[sel.clone()];
            (sel, false, suggested_name(text))
        } else {
            // カーソルのある見出しの節（見出しの次の行から、同じかより上の見出しの手前まで）
            let headings = parse::parse(&tab.text).headings;
            let line = tab.text[..tab.cursor.min(tab.text.len())]
                .matches('\n')
                .count();
            let Some(i) = headings.iter().rposition(|h| h.line <= line) else {
                self.toast("切り出す範囲を選ぶか、見出しの中で実行してください");
                return;
            };
            let h = &headings[i];
            let end_line = headings[i + 1..]
                .iter()
                .find(|n| n.level <= h.level)
                .map(|n| n.line);
            let start = editor::line_start(&tab.text, h.line + 1).min(tab.text.len());
            let end = end_line.map_or(tab.text.len(), |l| editor::line_start(&tab.text, l));
            if start >= end || tab.text[start..end].trim().is_empty() {
                self.toast("この見出しの下には切り出す本文がありません");
                return;
            }
            (start..end, true, sanitize_name(&h.text))
        };
        self.dialog = Some(Dialog::Extract {
            path: tab.path.clone(),
            range,
            version: tab.version,
            heading,
            name,
        });
    }

    /// 切り出しを行う: 新しいノートを作り、元の範囲をそのノートへのリンクに置き換える（Ctrl+Zで戻せる）。
    fn extract(
        &mut self,
        path: &str,
        range: std::ops::Range<usize>,
        version: u64,
        heading: bool,
        name: &str,
        ctx: &egui::Context,
    ) {
        if self.refuse_read_only(path) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
            return;
        };
        if tab.version != version || range.end > tab.text.len() {
            self.toast("ノートが変わったので切り出しを取りやめました。もう一度選んでください");
            return;
        }
        let body = tab.text[range.clone()].trim_matches('\n').to_string() + "\n";
        let body_starts_blank = tab.text[range.clone()].starts_with('\n');
        let dir = parent_dir(path);
        let full = if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        };
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let created = match vault.create_note(&full, &body) {
            Ok(p) => p,
            Err(e) => return self.toast(format!("作れません: {e:#}")),
        };
        self.generation += 1;
        let title = file_name(&created).trim_end_matches(".md").to_string();
        let link = if heading {
            // 見出しの直後の空行は残す
            let blank = if body_starts_blank { "\n" } else { "" };
            format!("{blank}[[{title}]]\n\n")
        } else {
            format!("[[{title}]]")
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
            let mut text = tab.text.clone();
            text.replace_range(range.clone(), &link);
            let end = range.start + link.trim_end().len();
            replace_text_undoable(ctx, tab, text, range.start..end);
            tab.focus = true;
        }
        self.toast(format!(
            "「{title}」に切り出しました（Ctrl+Zで元の本文に戻せます）"
        ));
    }

    /// 結合を行う: 結合先の末尾に本文を足し、リンクを付け替え、結合元をゴミ箱へ移す。
    fn merge(&mut self, source: &str, target: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let done = match vault.merge(source, target) {
            Ok(u) => u,
            Err(e) => return self.toast(format!("結合できません: {e:#}")),
        };
        let trashed = trash::delete(vault.abs(source));
        vault.rescan();
        self.generation += 1;
        self.tabs.retain(|t| t.path != source);
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.workspace.renamed(source, target);
        self.save_workspace();
        self.sync_tabs();
        self.open_note(target, None);
        let links = done.updated.len().saturating_sub(1);
        if let Err(e) = trashed {
            return self.toast(format!("結合しましたが、結合元をゴミ箱へ移せません: {e}"));
        }
        let mut msg = format!(
            "「{}」を「{}」に結合しました（リンクを{links}件のノートで付け替え、結合元はゴミ箱へ）",
            file_name(source).trim_end_matches(".md"),
            file_name(target).trim_end_matches(".md"),
        );
        if let Some(skipped) = skipped_message(&done.skipped) {
            msg.push('\n');
            msg.push_str(&skipped);
        }
        self.toast(msg);
    }

    /// 保存したワークスペースを開く（今のタブは閉じる）。
    fn open_layout(&mut self, name: &str) {
        let Some(layout) = self.workspace.layouts.get(name).cloned() else {
            return;
        };
        self.save_all();
        self.tabs.clear();
        self.panes = crate::panes::Panes::default();
        for path in &layout.tabs {
            if self.vault.as_ref().is_some_and(|v| v.note(path).is_some()) {
                self.open_note(path, None);
            }
        }
        self.active = layout.active.min(self.tabs.len().saturating_sub(1));
        // 分割の配置を戻す（前の版で保存したものは、もう一方のペインのノートから作る）
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        self.panes = layout.panes.clone().unwrap_or_else(|| {
            crate::panes::Panes::from_legacy(&paths, layout.split.as_deref(), layout.focus_right)
        });
        self.sync_panes();
        self.show_graph = false;
        self.toast(format!("ワークスペース「{name}」を開きました"));
    }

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

    fn dialog_ui(&mut self, ctx: &egui::Context) {
        let vault_root = self.vault.as_ref().map(|v| v.root().to_path_buf());
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let mut confirm = false;
        let modal = egui::Modal::new(egui::Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(420.0);
            let input = |ui: &mut egui::Ui, title: &str, hint: &str, value: &mut String| {
                ui.heading(title);
                ui.add_space(6.0);
                let edit = TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                response.request_focus();
            };
            match dialog {
                Dialog::NewNote {
                    dir,
                    name,
                    template,
                } => {
                    let mut title = if dir.is_empty() {
                        "新規ノート".to_string()
                    } else {
                        format!("新規ノート（{dir}/）")
                    };
                    if let Some(t) = template {
                        let t = file_name(t);
                        title.push_str(&format!(" ・テンプレート: {}", t.trim_end_matches(".md")));
                    }
                    input(ui, &title, "ノート名（フォルダ/名前 も可）", name);
                }
                Dialog::NewFolder { dir, name } => {
                    let title = if dir.is_empty() {
                        "新規フォルダ".to_string()
                    } else {
                        format!("新規フォルダ（{dir}/）")
                    };
                    input(ui, &title, "フォルダ名", name);
                }
                Dialog::Rename { path, new } => {
                    input(ui, "改名 / 移動", "新しいパス", new);
                    ui.weak(format!(
                        "元: {path}  ・このノートへのリンクは自動で書き換えます"
                    ));
                }
                Dialog::RenameTag { old, new } => {
                    input(ui, "タグを改名", "新しい名前（`#` は要りません）", new);
                    ui.weak(format!(
                        "元: #{old}  ・vault 全体の本文とプロパティのタグを、子タグも含めて書き換えます"
                    ));
                }
                Dialog::CreateDaily { date, path } => {
                    ui.heading("デイリーノートを作る");
                    ui.add_space(6.0);
                    let day = date.format("%Y年%-m月%-d日");
                    ui.label(format!("{day} のデイリーノートはまだありません。作りますか？"));
                    ui.weak(path.as_str());
                }
                Dialog::RenameHeading { old, new, .. } => {
                    input(ui, "見出しを改名", "新しい見出し", new);
                    ui.weak(format!(
                        "元: {old}  ・この見出しへのリンクは自動で書き換えます"
                    ));
                }
                Dialog::Delete { paths } => {
                    ui.heading("ゴミ箱へ移動");
                    ui.add_space(6.0);
                    if let [path] = paths.as_slice() {
                        ui.label(format!("「{path}」をゴミ箱へ移動しますか？"));
                    } else {
                        ui.label(format!("{}件をゴミ箱へ移動しますか？", paths.len()));
                        path_list(ui, paths);
                    }
                }
                Dialog::MoveTo { paths, dir } => {
                    let title = format!("{}件を移動", paths.len());
                    input(ui, &title, "移動先のフォルダ（空ならいちばん上。無ければ作ります）", dir);
                    path_list(ui, paths);
                }
                Dialog::Extract {
                    heading, name, range, ..
                } => {
                    let what = if *heading { "見出しの節" } else { "選択範囲" };
                    input(ui, &format!("{what}を新しいノートに切り出す"), "新しいノートの名前", name);
                    ui.weak(format!(
                        "{}文字を同じフォルダの新しいノートに移し、元の場所はそのノートへのリンクにします",
                        range.len()
                    ));
                }
                Dialog::Merge { source, target } => {
                    ui.heading("ノートを結合");
                    ui.add_space(6.0);
                    ui.label(format!(
                        "「{}」の本文を「{}」の末尾に足します。",
                        file_name(source).trim_end_matches(".md"),
                        file_name(target).trim_end_matches(".md")
                    ));
                    ui.weak("結合元へのリンクは結合先に付け替え、結合元はゴミ箱へ移します。");
                }
                Dialog::SaveLayout { name } => {
                    input(ui, "ワークスペースを保存", "名前（同じ名前なら上書き）", name);
                    ui.weak("開いているタブと、左右の分割の配置を保存します");
                }
                Dialog::InsertTable { rows, columns } => {
                    ui.heading("表を挿入");
                    ui.add_space(4.0);
                    egui::Grid::new("table-size").show(ui, |ui| {
                        ui.label("列");
                        ui.add(egui::DragValue::new(columns).range(1..=30));
                        ui.end_row();
                        ui.label("行（見出しを除く）");
                        ui.add(egui::DragValue::new(rows).range(0..=200));
                        ui.end_row();
                    });
                    ui.weak("表の中では、Tab で次のセル、Enter で下のセルへ移ります");
                }
                Dialog::SaveSearch { name, query } => {
                    input(ui, "検索を残す", "名前（同じ名前なら上書き）", name);
                    ui.add_space(4.0);
                    ui.weak("条件");
                    ui.add(TextEdit::singleline(query).desired_width(f32::INFINITY));
                }
                Dialog::ToUtf8 {
                    path,
                    encoding,
                    preview,
                } => {
                    ui.heading("UTF-8 に変換");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("元の文字コード");
                        egui::ComboBox::from_id_salt("to-utf8")
                            .selected_text(*encoding)
                            .show_ui(ui, |ui| {
                                for name in robsidian_core::encoding::CHOICES {
                                    ui.selectable_value(encoding, name, *name);
                                }
                            });
                    });
                    if preview.as_ref().is_none_or(|(e, ..)| e != encoding) {
                        let bytes = vault_root
                            .as_ref()
                            .and_then(|root| std::fs::read(root.join(&*path)).ok())
                            .unwrap_or_default();
                        let (text, lossy) = robsidian_core::encoding::decode_as(&bytes, encoding)
                            .unwrap_or_default();
                        *preview = Some((*encoding, text.chars().take(2000).collect(), lossy));
                    }
                    ui.weak("下の文字が正しく読めることを確かめてください。");
                    if let Some((_, text, lossy)) = preview {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ScrollArea::vertical()
                                .max_height(220.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| ui.label(text.as_str()));
                        });
                        if *lossy {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                "この文字コードでは読めない文字があり、� に置き換わります。",
                            );
                        }
                    }
                    ui.weak("元のファイルの写しを .robsidian/history に残してから変換します。");
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                confirm |= ui.button("OK").clicked();
                ui.button("キャンセル").clicked()
            })
            .inner
        });
        confirm |= ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let cancel = modal.inner || modal.should_close();
        if !confirm {
            if cancel {
                self.dialog = None;
            }
            return;
        }
        let join = |dir: &str, name: &str| {
            let name = name.trim().trim_matches('/');
            if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            }
        };
        match self.dialog.take() {
            Some(Dialog::NewNote {
                dir,
                name,
                template,
            }) if !name.trim().is_empty() => {
                self.create_from(&join(&dir, &name), template.as_deref());
            }
            Some(Dialog::NewFolder { dir, name }) if !name.trim().is_empty() => {
                if let Some(vault) = self.vault.as_mut() {
                    match vault.create_dir(&join(&dir, &name)) {
                        Ok(()) => self.generation += 1,
                        Err(e) => self.toast(format!("フォルダを作成できません: {e:#}")),
                    }
                }
            }
            Some(Dialog::Rename { path, new }) if !new.trim().is_empty() => {
                self.rename(&path, &new)
            }
            Some(Dialog::RenameTag { old, new }) if new.trim() != old => {
                self.rename_tag(&old, &new)
            }
            Some(Dialog::CreateDaily { date, .. }) => self.open_daily(date),
            Some(Dialog::RenameHeading {
                path,
                line,
                old,
                new,
            }) if !new.trim().is_empty() => self.rename_heading(&path, line, &old, &new),
            Some(Dialog::Delete { paths }) => self.delete(&paths),
            Some(Dialog::MoveTo { paths, dir }) => self.move_files(&paths, &dir),
            Some(Dialog::Extract {
                path,
                range,
                version,
                heading,
                name,
            }) => {
                let name = sanitize_name(&name);
                if name.is_empty() {
                    self.toast("名前を入れてください");
                } else {
                    self.extract(&path, range, version, heading, &name, ctx);
                }
            }
            Some(Dialog::Merge { source, target }) => self.merge(&source, &target),
            Some(Dialog::ToUtf8 { path, encoding, .. }) => {
                let Some(vault) = self.vault.as_mut() else {
                    return;
                };
                match vault.to_utf8(&path, Some(encoding)) {
                    Ok(done) => {
                        self.generation += 1;
                        self.git.mark_stale();
                        self.sync_tabs();
                        let name = done.backup.display();
                        self.toast(format!(
                            "UTF-8 に変換しました（元のファイルの写し: {name}）"
                        ));
                    }
                    Err(e) => self.toast(format!("変換できません: {e:#}")),
                }
            }
            Some(Dialog::InsertTable { rows, columns }) => {
                if let Some(tab) = self.current() {
                    let at = tab.cursor.min(tab.text.len());
                    let edit = table::insert(&tab.text, at..at, rows, columns);
                    self.apply_edit(ctx, &edit);
                }
            }
            Some(Dialog::SaveSearch { name, query })
                if !name.trim().is_empty() && !query.trim().is_empty() =>
            {
                self.workspace.save_search(name.trim(), query.trim());
                self.save_workspace();
            }
            Some(Dialog::SaveLayout { name }) if !name.trim().is_empty() => {
                let name = name.trim().to_string();
                let layout = workspace::Layout {
                    tabs: self.tabs.iter().map(|t| t.path.clone()).collect(),
                    active: self.active,
                    split: None,
                    focus_right: false,
                    panes: Some(self.panes.clone()),
                };
                self.workspace.layouts.insert(name.clone(), layout);
                self.save_workspace();
                self.toast(format!("ワークスペース「{name}」を保存しました"));
            }
            _ => {}
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, at)) = &self.toast else { return };
        let remaining = Duration::from_secs(4).saturating_sub(at.elapsed());
        if remaining.is_zero() {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -36.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(msg);
                });
            });
        ctx.request_repaint_after(remaining);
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

/// プレビューの ```mermaid ブロックを、画像ができていれば画像に置き換える。
/// 作成中・失敗のときは、コードのまま見せて一言添える。
fn mermaid_images(
    src: &str,
    root: &std::path::Path,
    mermaid: &mut crate::mermaid::Mermaid,
    cfg: &Config,
    ctx: &egui::Context,
) -> String {
    use crate::mermaid::State;
    let blocks = crate::mermaid::blocks(src);
    if blocks.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for (range, body) in blocks {
        out.push_str(&src[at..range.start]);
        let block = &src[range.clone()];
        match mermaid.image(root, &body, cfg.dark, &cfg.mermaid_command, ctx) {
            Some(State::Ready(png)) => {
                let uri = png.display().to_string().replace('\\', "/");
                let uri = if uri.starts_with('/') {
                    format!("file://{uri}")
                } else {
                    format!("file:///{uri}")
                };
                // 空白を含むパスでも切れないよう <…> で囲む（エンコードはしない。読み込み側が解かないため）
                out.push_str(&format!("![Mermaid](<{uri}>)\n"));
            }
            Some(State::Pending) => {
                out.push_str("*Mermaid図を作成中…*\n\n");
                out.push_str(block);
            }
            Some(State::Failed(e)) => {
                out.push_str(&format!(
                    "*Mermaid図を作れませんでした: {e}（コマンドは設定で変えられます）*\n\n"
                ));
                out.push_str(block);
            }
            None => out.push_str(block),
        }
        at = range.end;
    }
    out.push_str(&src[at..]);
    out
}

/// ファイル名に使えない文字を除く
fn sanitize_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']'
            )
        })
        .collect();
    cleaned
        .trim()
        .chars()
        .take(50)
        .collect::<String>()
        .trim()
        .to_string()
}

/// 切り出す文字列から、新しいノートの名前の候補を作る（最初の空でない行。見出しや箇条書きの記号は除く）
fn suggested_name(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let line = line.trim_start_matches(['#', '-', '*', '+', '>', ' ']);
    sanitize_name(line)
}

/// 数式の文字の大きさ（表示数式は少し大きくする）
fn math_font(size: f32, display: bool) -> f32 {
    if display {
        size * 1.1
    } else {
        size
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

fn set_pane(id: usize) -> usize {
    PANE.with(|p| p.replace(id))
}

fn editor_id(path: &str) -> egui::Id {
    editor_id_in(path, PANE.with(std::cell::Cell::get))
}

fn editor_id_in(path: &str, pane: usize) -> egui::Id {
    egui::Id::unique(("editor", path, pane))
}

/// ペインの間でタブをドラッグするときの荷物（ノート, 元のペイン）
#[derive(Clone)]
struct TabDrag(String, usize);

/// 読み取り専用のノートを変えようとしたときの知らせ
const READ_ONLY: &str = "UTF-8 ではないノートは編集できません。先に UTF-8 に変換してください";

/// まとめての書き換えで飛ばしたノートの知らせ
/// ファイルを埋め込む書き方（ノートは埋め込まず、リンクにする）。
/// ファイル名だけで一意に辿れるなら、Obsidianと同じく名前だけで書く
fn embed_link(vault: &Vault, rel: &str, note: &str) -> String {
    if is_note_path(rel) {
        let shown = rel.trim_end_matches(".md");
        let name = file_name(shown);
        let short = vault.resolve(name, note) == Some(rel);
        return format!("[[{}]]", if short { name } else { shown });
    }
    let short = vault.resolve_file(file_name(rel), note) == Some(rel);
    format!("![[{}]]", if short { file_name(rel) } else { rel })
}

/// まとめて扱うものの一覧（長ければ途中まで）
fn path_list(ui: &mut egui::Ui, paths: &[String]) {
    for path in paths.iter().take(8) {
        ui.weak(path);
    }
    if paths.len() > 8 {
        ui.weak(format!("ほか{}件", paths.len() - 8));
    }
}

/// 検索の条件が1つの語かフレーズだけなら、その文字。`tag:` や除外などの条件があれば空
fn plain_term(query: &str) -> String {
    let phrase = query.strip_prefix('"').and_then(|q| q.strip_suffix('"'));
    match phrase {
        Some(p) if !p.contains('"') => p.to_string(),
        _ if query.starts_with('-')
            || query.contains([' ', '　', ':', '(', ')', '"', '/', '[']) =>
        {
            String::new()
        }
        _ => query.to_string(),
    }
}

fn skipped_message(skipped: &[(String, String)]) -> Option<String> {
    let (path, why) = skipped.first()?;
    Some(format!(
        "{}件のノートは書き換えられませんでした: {path}{}（{why}）",
        skipped.len(),
        if skipped.len() > 1 { " ほか" } else { "" }
    ))
}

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

/// 言及の文脈を、該当部分だけ目立たせて組む。
fn mention_job(ui: &egui::Ui, m: &Mention) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let font = egui::TextStyle::Small.resolve(ui.style());
    let weak = TextFormat::simple(font.clone(), ui.visuals().weak_text_color());
    let strong = TextFormat::simple(font, ui.visuals().strong_text_color());
    let mut job = LayoutJob::default();
    let (a, b) = (m.column, m.column + m.text.len());
    match (m.context.get(..a), m.context.get(a..b), m.context.get(b..)) {
        (Some(before), Some(hit), Some(after)) => {
            job.append(before, 0.0, weak.clone());
            job.append(hit, 0.0, strong);
            job.append(after, 0.0, weak);
        }
        _ => job.append(&m.context, 0.0, weak),
    }
    job
}

/// 検索結果の1行: 長ければ最初の一致の前後 `max` 文字ほどを切り出し（切ったところは「…」）、
/// 一致の位置（バイト範囲）を切り出した文字列での位置にして返す
fn search_snippet(
    text: &str,
    matches: &[(usize, usize)],
    max: usize,
) -> (String, Vec<(usize, usize)>) {
    let chars = text.chars().count();
    if chars <= max {
        return (text.to_string(), matches.to_vec());
    }
    // 最初の一致の少し前から始める
    let first = matches.first().map_or(0, |m| text[..m.0].chars().count());
    let start = first.saturating_sub(max / 4).min(chars - max);
    let end = start + max;
    let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(i, _)| i);
    let (bs, be) = (byte(start), byte(end));
    let head = if start > 0 { "…" } else { "" };
    let tail = if end < chars { "…" } else { "" };
    let out = format!("{head}{}{tail}", &text[bs..be]);
    let shift = head.len() as isize - bs as isize;
    let marks = matches
        .iter()
        .filter(|&&(a, b)| b > bs && a < be)
        .map(|&(a, b)| {
            let (a, b) = (a.max(bs), b.min(be));
            ((a as isize + shift) as usize, (b as isize + shift) as usize)
        })
        .collect();
    (out, marks)
}

/// ノーマルモードで、Vimのキーとして扱う入力。
fn vim_keys(event: &egui::Event) -> Option<Vec<vim::Key>> {
    use egui::Event;
    match event {
        Event::Text(t) => Some(
            t.chars()
                .map(|c| vim::Key::Char(vim::normalize_key(c)))
                .collect(),
        ),
        Event::Ime(egui::ImeEvent::Commit(t)) => Some(
            t.chars()
                .map(|c| vim::Key::Char(vim::normalize_key(c)))
                .collect(),
        ),
        Event::Ime(_) => Some(Vec::new()),
        // Ctrl+V は貼り付けとして届く（クリップボードが空なら届かないので、Ctrl+Q も使える）
        Event::Paste(_) | Event::PasteImage(_) => Some(vec![vim::Key::CtrlV]),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => match (key, *modifiers) {
            (Key::Escape, _) => Some(vec![vim::Key::Esc]),
            (Key::Enter, m) if m.is_none() => Some(vec![vim::Key::Enter]),
            (Key::Backspace, m) if m.is_none() => Some(vec![vim::Key::Backspace]),
            (Key::Delete, m) if m.is_none() => Some(vec![vim::Key::Char('x')]),
            (Key::R, m) if m.command_only() => Some(vec![vim::Key::CtrlR]),
            (Key::D, m) if m.command_only() => Some(vec![vim::Key::CtrlD]),
            (Key::U, m) if m.command_only() => Some(vec![vim::Key::CtrlU]),
            (Key::OpenBracket, m) if m.command_only() => Some(vec![vim::Key::Esc]),
            (Key::O, m) if m.command_only() => Some(vec![vim::Key::CtrlO]),
            (Key::I, m) if m.command_only() => Some(vec![vim::Key::CtrlI]),
            (Key::Tab, m) if m.is_none() => Some(vec![vim::Key::CtrlI]),
            (Key::Q, m) if m.command_only() => Some(vec![vim::Key::CtrlV]),
            _ => None,
        },
        _ => None,
    }
}

/// カーソルの移動だけで本文を変えない入力（ノーマルモードでもエディタに渡す）。
fn is_navigation(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown,
            ..
        }
    ) || matches!(event, egui::Event::Key { modifiers, .. } if modifiers.command && !matches!(event, egui::Event::Key { key: Key::V | Key::X, .. }))
}

/// 編集補助が受け取る入力。
enum EditKey {
    Enter,
    /// trueならShift+Tab
    Tab(bool),
    Checkbox,
    Wrap(&'static str),
    Type(char),
    Paste(String),
    PasteImage(std::sync::Arc<egui::ColorImage>),
}

fn classify(event: &egui::Event) -> Option<EditKey> {
    use egui::Event;
    match event {
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => match (key, *modifiers) {
            (Key::Enter, m) if m.is_none() => Some(EditKey::Enter),
            (Key::Tab, m) if m.is_none() => Some(EditKey::Tab(false)),
            (Key::Tab, m) if m == Modifiers::SHIFT => Some(EditKey::Tab(true)),
            (Key::L, m) if m.command_only() => Some(EditKey::Checkbox),
            (Key::B, m) if m.command_only() => Some(EditKey::Wrap("**")),
            (Key::I, m) if m.command_only() => Some(EditKey::Wrap("*")),
            _ => None,
        },
        Event::Text(t) => {
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if "([{\"`*_=~)]".contains(c) => Some(EditKey::Type(c)),
                _ => None,
            }
        }
        Event::Paste(t) => Some(EditKey::Paste(t.clone())),
        Event::PasteImage(img) => Some(EditKey::PasteImage(img.clone())),
        _ => None,
    }
}

/// TextEditが本文を変える入力か（編集補助の入力より前にあると、順序が崩れる）。
fn changes_text(event: &egui::Event) -> bool {
    use egui::Event;
    match event {
        Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Ime(_) => true,
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            modifiers.command
                || matches!(
                    key,
                    Key::Enter
                        | Key::Tab
                        | Key::Backspace
                        | Key::Delete
                        | Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::Home
                        | Key::End
                        | Key::PageUp
                        | Key::PageDown
                )
        }
        _ => false,
    }
}

/// 入力の中から、編集補助で扱える最初のものを取り出す。`try_edit` が Some を返したものだけを取る
/// （Noneなら通常の入力としてTextEditに任せる）。それより前に本文を変える入力があれば、
/// 順序を保つためにその入力以降を次のフレームへ回す。
fn take_edit_event<T>(
    events: &mut Vec<egui::Event>,
    deferred: &mut Vec<egui::Event>,
    mut try_edit: impl FnMut(&EditKey) -> Option<T>,
) -> Option<(EditKey, T)> {
    let mut blocked = false;
    for i in 0..events.len() {
        if let Some(key) = classify(&events[i]) {
            if let Some(result) = try_edit(&key) {
                if blocked {
                    deferred.extend(events.drain(i..));
                    return None;
                }
                events.remove(i);
                return Some((key, result));
            }
        }
        blocked |= changes_text(&events[i]);
    }
    None
}

/// 折りたたみの三角。押されたら true
fn fold_arrow(
    ui: &egui::Ui,
    painter: &egui::Painter,
    id: egui::Id,
    c: egui::Pos2,
    size: f32,
    open: bool,
    color: egui::Color32,
) -> bool {
    let r = size * 0.32;
    let v = |x: f32, y: f32| c + egui::vec2(x * r, y * r);
    let points = if open {
        vec![v(-1.0, -0.5), v(1.0, -0.5), v(0.0, 0.6)]
    } else {
        vec![v(-0.5, -1.0), v(-0.5, 1.0), v(0.6, 0.0)]
    };
    painter.add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
    let rect = egui::Rect::from_center_size(c, egui::Vec2::splat(size * 1.4));
    if !painter.clip_rect().contains_rect(rect) {
        return false;
    }
    let hit = ui.interact(rect, id, egui::Sense::click());
    if hit.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    hit.on_hover_text(if open { "折りたたむ" } else { "開く" })
        .clicked()
}

/// 本文の右クリックのメニュー。何か選んだら Some（アプリの動作が要らないものは中身が None）
fn editor_menu(
    ui: &mut egui::Ui,
    text: &str,
    at: usize,
    selected: bool,
    read_only: bool,
) -> Option<Option<Action>> {
    let mut picked = None;
    if editor::follow_at(text, at).is_some() {
        if ui.button("リンクを開く").clicked() {
            picked = Some(Some(Action::Run(Command::FollowLink)));
        }
        ui.separator();
    }
    for (name, command, enabled) in [
        (
            "切り取り",
            egui::ViewportCommand::RequestCut,
            selected && !read_only,
        ),
        ("コピー", egui::ViewportCommand::RequestCopy, selected),
        ("貼り付け", egui::ViewportCommand::RequestPaste, !read_only),
    ] {
        if ui.add_enabled(enabled, egui::Button::new(name)).clicked() {
            ui.ctx().send_viewport_cmd(command);
            picked = Some(None);
        }
    }
    if read_only {
        return picked;
    }
    ui.separator();
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    // 全体を読むのは、見出しらしい行のときだけ
    let heading = text[line..]
        .trim_start_matches([' ', '\t'])
        .starts_with('#')
        && {
            let n = text[..line].matches('\n').count();
            parse::parse(text).headings.iter().any(|h| h.line == n)
        };
    if heading && ui.button("見出しを改名…").clicked() {
        picked = Some(Some(Action::Run(Command::RenameHeading)));
    }
    if !table::contains(text, at) {
        if ui.button("表を挿入…").clicked() {
            picked = Some(Some(Action::Run(Command::InsertTable)));
        }
        return picked;
    }
    let groups: [(&str, &[(&str, Op)]); 3] = [
        (
            "行",
            &[
                ("上に追加", Op::RowAbove),
                ("下に追加", Op::RowBelow),
                ("上へ移動", Op::RowUp),
                ("下へ移動", Op::RowDown),
                ("削除", Op::RowDelete),
            ],
        ),
        (
            "列",
            &[
                ("左に追加", Op::ColumnBefore),
                ("右に追加", Op::ColumnAfter),
                ("左へ移動", Op::ColumnLeft),
                ("右へ移動", Op::ColumnRight),
                ("削除", Op::ColumnDelete),
            ],
        ),
        (
            "列の寄せ",
            &[
                ("左", Op::AlignLeft),
                ("中央", Op::AlignCenter),
                ("右", Op::AlignRight),
            ],
        ),
    ];
    for (title, ops) in groups {
        ui.menu_button(title, |ui| {
            for &(name, op) in ops {
                if ui.button(name).clicked() {
                    picked = Some(Some(Action::Run(Command::Table(op))));
                }
            }
        });
    }
    if ui.button("桁をそろえる").clicked() {
        picked = Some(Some(Action::Run(Command::Table(Op::Format))));
    }
    picked
}

fn response_focus(output: &egui::text_edit::TextEditOutput) -> bool {
    output.response.response.has_focus()
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // ホイールのスクロールを、egui がならして遅らせる前に、すぐ反映される形に直す
        if !self.cfg.smooth_scroll {
            crate::wheel::make_immediate(raw_input);
        }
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
            self.open_url(&url);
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
mod composer_tests {
    use super::*;

    #[test]
    fn names_for_extracted_notes() {
        assert_eq!(suggested_name("\n\n## 設計の方針\n本文"), "設計の方針");
        assert_eq!(suggested_name("- 買い物: 牛乳/卵 [[x]]"), "買い物 牛乳卵 x");
        assert_eq!(sanitize_name("  a#b^c?  "), "abc");
        assert_eq!(sanitize_name(&"長".repeat(80)).chars().count(), 50);
    }

    #[test]
    fn search_snippets_keep_marks() {
        // 短ければそのまま
        let (t, m) = search_snippet("abc rust", &[(4, 8)], 60);
        assert_eq!((t.as_str(), m), ("abc rust", vec![(4, 8)]));
        // 長ければ、最初の一致の前後を切り出す
        let text = format!("{}rust{}", "あ".repeat(100), "い".repeat(100));
        let at = "あ".repeat(100).len();
        let (t, m) = search_snippet(&text, &[(at, at + 4)], 20);
        assert!(t.starts_with('…') && t.ends_with('…'));
        assert_eq!(&t[m[0].0..m[0].1], "rust");
        assert_eq!(t.chars().count(), 22);
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod ui_tests;
