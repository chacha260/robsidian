//! コマンドの一覧（コマンドパレットに出すもの）と、既定のショートカット。

use crate::fold;
use eframe::egui::{Key, Modifiers};
use robsidian_core::table::Op;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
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
    /// 書式を付けずに貼り付け
    PastePlain,
    /// ほかのアプリから開くためのリンク
    CopyUrl,
}

pub const CTRL: Modifiers = Modifiers::COMMAND;
pub const CTRL_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
/// 戻る / 進むの修飾キー。macOS では Option+← が単語の移動なので、Obsidian と同じ Cmd+Option にする
const NAV: Modifiers = if cfg!(target_os = "macos") {
    Modifiers::COMMAND.plus(Modifiers::ALT)
} else {
    Modifiers::ALT
};

impl Command {
    /// 設定に残す、変わらない名前（`Table.RowAbove`）。`shortcut_ids.txt` で固定している
    pub fn id(self) -> String {
        format!("{self:?}").replace('(', ".").replace(')', "")
    }

    /// コマンドパレットで英語でも検索できるようにするための語（小文字、空白区切り）。
    pub fn keywords(self) -> &'static str {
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
            Command::PastePlain => "paste plain text without formatting",
            Command::CopyUrl => "copy url uri link robsidian",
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

pub type CommandEntry = (Command, &'static str, Option<(Modifiers, Key)>);

impl Command {
    /// 設定の「コアプラグイン」でオフにされていないか
    pub fn enabled(self, f: &crate::config::Features) -> bool {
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

/// (コマンド, 表示名, ショートカット)。Shift付きを先に並べること（先に一致した方が勝つ）。
pub const COMMANDS: &[CommandEntry] = &[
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
    (
        Command::PastePlain,
        "書式なしで貼り付け（文字だけ）",
        Some((CTRL_SHIFT, Key::V)),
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
    (
        Command::CopyUrl,
        "このノートを開くリンク（robsidian://）をコピー",
        None,
    ),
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
