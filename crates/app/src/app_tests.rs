//! 画面を出さずにアプリを動かし、入力から保存までの主な流れを確かめる。
//!
//! 描いた結果の見た目は見ない（`.claude/skills/gui-check`）。ここで見るのは、キーを押した後の本文・
//! タブ・ファイルの中身。

use super::panels::plain_term;
use super::*;
use crate::commands::{CTRL, CTRL_SHIFT};
use egui_kittest::{kittest::Queryable, Harness};

struct Ui {
    h: Harness<'static, Option<App>>,
    dir: tempfile::TempDir,
}

impl Ui {
    /// ノートのある vault を開いて、アプリを始める
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with(files, |_| {})
    }

    fn with(files: &[(&str, &str)], set: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let abs = dir.path().join(path);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, text).unwrap();
        }
        let mut cfg = Config {
            autosave_secs: 0.3,
            ..Config::default()
        };
        set(&mut cfg);
        let root = dir.path().to_path_buf();
        let h = Harness::builder()
            .with_size([1280.0, 800.0])
            // 日本語フォントの無い環境（CI の Linux など）でも、アプリと同じく四角で描いて続ける
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut Option<App>| match app {
                    Some(app) => app.ui_inner(ui),
                    // フォントは次のフレームから使えるので、最初のフレームでは描かない
                    None => {
                        *app = Some(App::with_config(ui.ctx(), cfg.clone(), Some(root.clone())));
                    }
                },
                None,
            );
        let mut ui = Self { h, dir };
        ui.frames(3);
        ui
    }

    fn app(&mut self) -> &mut App {
        self.h.state_mut().as_mut().expect("started")
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.h.step();
        }
    }

    /// ノートを開き、本文の `at` バイト目にカーソルを置く
    fn open(&mut self, path: &str, at: usize) {
        self.app().open_note(path, None);
        let tab = self.app().tabs.iter_mut().find(|t| t.path == path).unwrap();
        tab.place_cursor = Some(at);
        tab.focus = true;
        self.frames(3);
    }

    fn end(&mut self, path: &str) {
        let end = self.dir.path().join(path);
        self.open(path, std::fs::read_to_string(end).unwrap().len());
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        self.h.key_press_modifiers(modifiers, key);
        self.frames(3);
    }

    fn keys(&mut self, keys: &[Key]) {
        for &k in keys {
            self.key(Modifiers::NONE, k);
        }
    }

    /// 1文字ずつ打つ
    fn typing(&mut self, text: &str) {
        for c in text.chars() {
            self.h.event(egui::Event::Text(c.to_string()));
            self.frames(1);
        }
        self.frames(2);
    }

    fn text(&mut self) -> String {
        let app = self.app();
        app.tabs[app.active].text.clone()
    }

    fn paths(&mut self) -> Vec<String> {
        self.app().tabs.iter().map(|t| t.path.clone()).collect()
    }

    /// 自動保存を待ってから読む
    fn saved(&mut self, path: &str) -> String {
        std::thread::sleep(Duration::from_millis(350));
        self.frames(2);
        std::fs::read_to_string(self.dir.path().join(path)).unwrap()
    }
}

#[test]
fn typing_is_saved_and_undone() {
    let mut ui = Ui::new(&[("a.md", "一\n")]);
    ui.end("a.md");
    ui.typing("- x");
    ui.keys(&[Key::Enter]);
    ui.typing("y");
    assert_eq!(ui.text(), "一\n- x\n- y");
    assert_eq!(ui.saved("a.md"), "一\n- x\n- y");
    for _ in 0..8 {
        ui.key(Modifiers::COMMAND, Key::Z);
    }
    assert_eq!(ui.text(), "一\n");
}

#[test]
fn link_completion_inserts_the_note() {
    let mut ui = Ui::new(&[("a.md", ""), ("会議.md", "# 議題\n")]);
    ui.end("a.md");
    ui.typing("[[会");
    assert!(ui.app().completion.is_some());
    ui.keys(&[Key::Enter]);
    assert_eq!(ui.text(), "[[会議]]");
    ui.typing(" [[会議#議");
    ui.keys(&[Key::Enter]);
    assert_eq!(ui.text(), "[[会議]] [[会議#議題]]");
}

#[test]
fn block_completion_marks_the_target() {
    let mut ui = Ui::new(&[("a.md", "前の段落\n\n"), ("b.md", "- 一\n- 二\n")]);
    ui.end("a.md");
    ui.typing("[[b#^二");
    ui.keys(&[Key::Enter]);
    let text = ui.text();
    let id = text
        .strip_prefix("前の段落\n\n[[b#")
        .and_then(|r| r.strip_suffix("]]"))
        .unwrap()
        .to_string();
    assert_eq!(ui.saved("b.md"), format!("- 一\n- 二 {id}\n"));
    // 同じノートの中は、リンクと目印が一度に入る
    ui.typing(" [[#^前");
    ui.keys(&[Key::Enter]);
    let text = ui.text();
    let id = block::blocks(&text)[0].id.clone().unwrap();
    assert!(text.starts_with(&format!("前の段落 ^{id}\n")), "{text}");
    assert!(text.ends_with(&format!(" [[#^{id}]]")), "{text}");
    // カーソルはリンクの後ろにある
    ui.typing("!");
    assert!(ui.text().ends_with("]]!"));
}

#[test]
fn links_open_tabs_at_the_target() {
    let mut ui = Ui::new(&[("a.md", "[[b#^x]]"), ("b.md", "# 見出し\n\n一\n\n二 ^x\n")]);
    ui.end("a.md");
    let ctx = ui.h.ctx.clone();
    ui.app().follow_link("b#^x", "a.md", &ctx);
    ui.frames(3);
    assert_eq!(ui.paths(), ["a.md", "b.md"]);
    let app = ui.app();
    let tab = &app.tabs[app.active];
    assert_eq!(tab.path, "b.md");
    assert_eq!(tab.text[..tab.cursor].matches('\n').count(), 4);
    ui.key(Modifiers::COMMAND, Key::W);
    assert_eq!(ui.paths(), ["a.md"]);
}

#[test]
fn split_panes_share_the_text() {
    let mut ui = Ui::new(&[("a.md", "x")]);
    ui.end("a.md");
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::ToggleSplit, &ctx);
    ui.frames(4);
    ui.typing("yz");
    assert_eq!(ui.text(), "xyz");
    assert_eq!(ui.paths(), ["a.md"]);
    assert_eq!(ui.saved("a.md"), "xyz");
}

#[test]
fn notes_in_other_encodings_stay_as_they_are() {
    let mut ui = Ui::new(&[("a.md", "")]);
    let path = ui.dir.path().join("s.md");
    let bytes = b"\x93\xfa\x96\x7b\x8c\xea\x82\xcc\x83\x81\x83\x82\n";
    std::fs::write(&path, bytes).unwrap();
    ui.app().vault.as_mut().unwrap().rescan();
    ui.open("s.md", 0);
    ui.typing("x");
    std::thread::sleep(Duration::from_millis(350));
    ui.frames(3);
    assert_eq!(ui.text(), "日本語のメモ\n");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn outside_changes_do_not_erase_edits() {
    let mut ui = Ui::new(&[("a.md", "元")]);
    ui.end("a.md");
    ui.typing("編集");
    std::fs::write(ui.dir.path().join("a.md"), "外部").unwrap();
    assert_eq!(ui.saved("a.md"), "外部");
    assert_eq!(ui.text(), "元編集");
    assert!(ui.app().tabs[0].conflict.is_some());
}

#[test]
fn search_panel_finds_and_opens() {
    let mut ui = Ui::new(&[("a.md", "りんご\n"), ("b.md", "みかん\nりんご\n")]);
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    ui.typing("りんご -みかん");
    let hits: Vec<_> = ui
        .app()
        .search_hits
        .iter()
        .map(|h| h.path.clone())
        .collect();
    assert_eq!(hits, ["a.md"]);
}

#[test]
fn vim_keys_do_not_type() {
    let mut ui = Ui::with(&[("a.md", "一\n二\n三\n")], |c| c.vim = true);
    ui.open("a.md", 0);
    ui.typing("jdd");
    assert_eq!(ui.text(), "一\n三\n");
    ui.typing("ix");
    ui.keys(&[Key::Escape]);
    ui.typing("u");
    assert_eq!(ui.text(), "一\n三\n");
}

#[test]
fn table_cells_are_walked_with_keys() {
    let mut ui = Ui::new(&[("a.md", "| a | b |\n|---|---|")]);
    ui.end("a.md");
    ui.keys(&[Key::Enter]);
    ui.typing("1");
    ui.keys(&[Key::Tab]);
    ui.typing("2");
    ui.key(Modifiers::SHIFT, Key::Tab);
    assert_eq!(ui.text(), "| a | b |\n|---|---|\n| 1 | 2 |");
    // 移動だけなら、本文は変わったことにならない
    let version = ui.app().tabs[0].version;
    ui.keys(&[Key::Tab]);
    ui.key(Modifiers::SHIFT, Key::Tab);
    assert_eq!(ui.app().tabs[0].version, version);
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::Table(Op::ColumnAfter), &ctx);
    ui.frames(3);
    ui.typing("x");
    assert_eq!(
        ui.text(),
        "| a   |     | b   |\n| --- | --- | --- |\n| 1   | x    | 2   |"
    );
    // 続けて打った文字は、表の操作と一緒に戻る
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.text(), "| a | b |\n|---|---|\n| 1 | 2 |");
}

#[test]
fn spreadsheet_cells_are_pasted_as_a_table() {
    let mut ui = Ui::new(&[("a.md", "")]);
    ui.end("a.md");
    ui.h.event(egui::Event::Paste("a\tb\n1\t2\n".into()));
    ui.frames(3);
    assert_eq!(ui.text(), "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n");
}

#[test]
fn web_pages_are_pasted_as_markdown() {
    let mut ui = Ui::new(&[("a.md", "前"), ("c.md", "```\n")]);
    ui.app().read_html = || {
        Some("<h2>題</h2><ul><li><a href='https://a.jp'>リンク</a></li><li>項目</li></ul>".into())
    };
    let paste = |ui: &mut Ui| {
        ui.h.event(egui::Event::Paste("題\nリンク\n項目".into()));
        ui.frames(3);
    };
    ui.end("a.md");
    paste(&mut ui);
    let want = "前\n\n## 題\n\n- [リンク](https://a.jp)\n- 項目";
    assert_eq!(ui.text(), want);
    // 1回で元に戻る
    ui.key(CTRL, Key::Z);
    assert_eq!(ui.text(), "前");
    // 書式なし。その次からは、また書式付き
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::PastePlain, &ctx);
    paste(&mut ui);
    assert_eq!(ui.text(), "前題\nリンク\n項目");
    ui.key(CTRL, Key::Z);
    ui.frames(3);
    paste(&mut ui);
    assert_eq!(ui.text(), want);
    // コードブロックの中と、設定でオフにしたときは、文字だけ
    ui.end("c.md");
    paste(&mut ui);
    assert_eq!(ui.text(), "```\n題\nリンク\n項目");
    ui.app().cfg.paste_html = false;
    ui.end("a.md");
    ui.key(CTRL, Key::A);
    paste(&mut ui);
    assert_eq!(ui.text(), "題\nリンク\n項目");
}

#[test]
fn links_from_other_apps_only_show_things() {
    let mut ui = Ui::new(&[("a.md", ""), ("日 記/b.md", "# x\n\n# y\n"), ("p.sh", "")]);
    let ctx = ui.h.ctx.clone();
    let name = vault_name(ui.dir.path()).into_owned();
    let open = |ui: &mut Ui, url: &str| {
        ui.app().toast = None;
        ui.app().open_link(url, &ctx);
        ui.app().toast.as_ref().map(|t| t.0.clone())
    };
    let url = uri::to_note(&name, "日 記/b.md");
    assert_eq!(open(&mut ui, &format!("{url}%23y")), None);
    let app = ui.app();
    assert_eq!(app.tabs[app.active].path, "日 記/b.md");
    assert_eq!(app.tabs[app.active].jump, Some(2));
    // 無いノートを作ったり、vault の外や、ほかのアプリで開くものを開いたりしない
    for (url, why) in [
        ("robsidian://open?file=new", "見つかりません"),
        ("robsidian://open?file=../../etc/passwd", "見つかりません"),
        ("robsidian://open?file=p.sh", "見つかりません"),
        ("robsidian://open?path=/etc/passwd", "外です"),
        ("robsidian://open?vault=other&file=a", "違います"),
        ("robsidian://new?name=z&content=z", "行えません"),
    ] {
        let message = open(&mut ui, url).unwrap_or_default();
        assert!(message.contains(why), "{url}: {message}");
    }
    assert_eq!(ui.paths(), ["日 記/b.md"]);
    assert!(!ui.dir.path().join("new.md").exists() && !ui.dir.path().join("z.md").exists());
    assert_eq!(open(&mut ui, "robsidian://search?query=x"), None);
    assert_eq!(ui.app().search_query, "x");
}

#[test]
fn clicking_a_drawn_table_picks_the_cell() {
    // 2列目は、見た目では元の文字よりずっと右にある
    let table = "| a | b |\n|---|---|\n| [[長い長い長い長い名前のノート\\|x]] | 2 |\n";
    for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
        let mut ui = Ui::new(&[("a.md", &format!("文\n\n{table}"))]);
        ui.open("a.md", 0);
        ui.frames(3);
        // 描いた表の、1行目の2列目（`b`）
        let row = {
            let app = ui.app();
            let layout = app.tabs[0].layouts.values().next().unwrap();
            let deco = layout.blocks.decos().iter().find_map(|d| match &d.kind {
                editor::DecoKind::Table(rows) => Some(rows[1].cells.clone()),
                _ => None,
            });
            deco.expect("the table is drawn")
        };
        assert_eq!(row, ["[[長い長い長い長い名前のノート|x]]", "2"]);
        let id = editor_id("a.md");
        let rect = ui.h.ctx.read_response(id).unwrap().rect;
        // 1列目は `x` の1文字の幅しかないので、2列目は左端のすぐ右から始まる
        let pos = egui::pos2(rect.left() + 60.0, rect.top() + 104.0);
        ui.h.event(egui::Event::PointerMoved(pos));
        ui.frames(1);
        for pressed in [true, false] {
            ui.h.event(egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
            ui.frames(1);
        }
        ui.frames(3);
        let app = ui.app();
        let end = app.tabs[0].text.find("| 2").unwrap() + 3;
        assert_eq!(app.tabs[0].cursor, end, "{button:?}");
    }
}

#[test]
fn folded_headings_are_stepped_over_and_opened_by_jumps() {
    let doc = "前\n# 一\n本文1\n本文2\n# 二\n本文3\n";
    let mut ui = Ui::new(&[("a.md", doc)]);
    let at = |s: &str| doc.find(s).unwrap();
    ui.open("a.md", at("本文2"));
    let ctx = ui.h.ctx.clone();
    let hidden = |ui: &mut Ui| ui.app().tabs[0].folds.hidden().len();
    ui.app().run(Command::Fold(fold::Op::Toggle), &ctx);
    ui.frames(3);
    // カーソルは見出しの行の終わりへ出る。下へ動くと、次の見出しへ
    assert_eq!(
        (hidden(&mut ui), ui.app().tabs[0].cursor),
        (1, at("\n本文1"))
    );
    ui.keys(&[Key::ArrowDown]);
    assert_eq!(ui.app().tabs[0].cursor, at("# 二") + "# 二".len());
    ui.keys(&[Key::ArrowUp]);
    assert_eq!(ui.app().tabs[0].cursor, at("\n本文1"));
    ui.keys(&[Key::ArrowRight]);
    assert_eq!((hidden(&mut ui), ui.app().tabs[0].cursor), (1, at("# 二")));
    // 上に書き足しても畳んだまま。ファイルには、畳んだことは残らない
    ui.open("a.md", 0);
    ui.typing("x");
    assert_eq!(hidden(&mut ui), 1);
    assert_eq!(ui.saved("a.md"), format!("x{doc}"));
    ui.keys(&[Key::Backspace]);
    assert_eq!(hidden(&mut ui), 1);
    // 隠れた行への移動では開く
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::Fold(fold::Op::CloseAll), &ctx);
    ui.frames(3);
    assert_eq!(hidden(&mut ui), 2);
    ui.app().open_note("a.md", Some(3));
    ui.frames(3);
    assert_eq!((hidden(&mut ui), ui.app().tabs[0].cursor), (1, at("本文2")));
    // 見出しの終わりで改行すると、書いた行が見える
    ui.app().run(Command::Fold(fold::Op::CloseAll), &ctx);
    ui.frames(3);
    ui.open("a.md", at("\n本文1"));
    assert_eq!(hidden(&mut ui), 2);
    ui.keys(&[Key::Enter]);
    ui.frames(2);
    assert_eq!(hidden(&mut ui), 1);
}

#[test]
fn closed_tabs_come_back() {
    let mut ui = Ui::new(&[("a.md", ""), ("b.md", "一二三"), ("c.md", "")]);
    for p in ["a.md", "b.md", "c.md"] {
        ui.open(p, 0);
    }
    ui.open("b.md", "一二".len());
    ui.key(CTRL, Key::W);
    assert_eq!(ui.paths(), ["a.md", "c.md"]);
    ui.key(CTRL_SHIFT, Key::T);
    // 元の並びと、カーソルの位置に戻る
    let app = ui.app();
    assert_eq!(app.panes.tabs(0), ["a.md", "b.md", "c.md"]);
    assert_eq!(app.tabs[app.active].path, "b.md");
    ui.typing("x");
    assert_eq!(ui.text(), "一二x三");

    // 固定したタブは、閉じる操作で閉じない
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::TogglePin, &ctx);
    ui.key(CTRL, Key::W);
    assert_eq!(ui.paths().len(), 3);
    ui.open("c.md", 0);
    ui.app().run(Command::CloseOthers, &ctx);
    ui.frames(2);
    assert_eq!(ui.app().panes.tabs(0), ["b.md", "c.md"]);
    // 改名しても固定のまま
    ui.app().rename("b.md", "d");
    ui.frames(2);
    assert!(ui.app().panes.pinned.contains("d.md"));
    // 閉じた後に消したノートは飛ばす
    ui.key(CTRL, Key::W);
    std::fs::remove_file(ui.dir.path().join("c.md")).unwrap();
    ui.app().vault.as_mut().unwrap().rescan();
    ui.key(CTRL_SHIFT, Key::T);
    assert_eq!(ui.app().panes.tabs(0), ["a.md", "d.md"]);
}

#[test]
fn renaming_a_heading_updates_links() {
    let mut ui = Ui::new(&[("a.md", "# 古い\n\n本文"), ("b.md", "[[a#古い]]")]);
    ui.open("b.md", 0);
    ui.end("a.md");
    ui.typing("と");
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::RenameHeading, &ctx);
    let Some(Dialog::RenameHeading { new, .. }) = &mut ui.app().dialog else {
        panic!("改名の窓が出ない");
    };
    *new = "新しい".to_string();
    ui.frames(2);
    ui.keys(&[Key::Enter]);
    assert!(ui.app().dialog.is_none());
    assert_eq!(ui.text(), "# 新しい\n\n本文と");
    assert_eq!(ui.saved("b.md"), "[[a#新しい]]");
    // 開いているほかのタブにも反映される
    let app = ui.app();
    assert_eq!(app.tabs[0].text, "[[a#新しい]]");
}

#[test]
fn calendar_opens_and_creates_daily_notes() {
    let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
    let mut ui = Ui::with(
        &[
            (
                ".obsidian/daily-notes.json",
                r#"{"folder":"日誌","template":"型"}"#,
            ),
            ("型.md", "# {{date}}"),
            (
                "日誌/2026-03-02.md",
                "- [ ] a 📅 2026-03-05\n- [ ] b 📅 2026-03-05\n- [x] c 📅 2026-03-06",
            ),
        ],
        |c| c.show_calendar = true,
    );
    ui.app().calendar_month = day(1);
    ui.frames(2);
    let app = ui.app();
    let marks = &app.calendar_marks.as_ref().unwrap().1;
    let mark = |d| (marks[&day(d)].1.note, marks[&day(d)].1.tasks);
    assert_eq!(
        (mark(2), mark(5), mark(6)),
        ((true, 0), (false, 2), (false, 0))
    );
    let ctx = ui.h.ctx.clone();
    ui.app().apply(Action::Daily(day(2)), &ctx);
    assert_eq!(ui.paths(), ["日誌/2026-03-02.md"]);
    // 無い日は、確かめてから作る。テンプレートの日付は、その日になる
    ui.app().apply(Action::Daily(day(9)), &ctx);
    assert_eq!(ui.paths().len(), 1);
    ui.frames(2);
    ui.keys(&[Key::Enter]);
    assert_eq!(ui.text(), "# 2026-03-09");
}

#[test]
fn renaming_a_tag_changes_open_notes() {
    let mut ui = Ui::new(&[
        ("a.md", "#仕事 "),
        ("b.md", "---\ntags: [仕事/会議]\n---\n"),
    ]);
    ui.end("a.md");
    ui.typing("後");
    ui.app().rename_tag("仕事", "業務");
    ui.frames(2);
    assert_eq!(ui.text(), "#業務 後");
    assert!(ui.saved("b.md").contains("業務/会議"));
}

/// ファイル一覧の操作
#[test]
fn replacing_in_all_notes_and_back() {
    let mut ui = Ui::new(&[("a.md", "foo\nfoo"), ("b.md", "Foo"), ("c.md", "x")]);
    ui.end("a.md");
    ui.typing(" foo");
    ui.key(CTRL_SHIFT, Key::H);
    ui.typing("foo");
    // 置換の欄に打つ（検索の欄の次は「大文字小文字」と「正規表現」のボタン）
    ui.keys(&[Key::Tab, Key::Tab, Key::Tab]);
    ui.typing("bar");
    // 保存していなかった編集も対象になる
    ui.h.get_by_label("選んだ4か所を置換");
    // 1件外す（a.md の見出し・1行目・2行目2つ・b.md の見出し・1行目の順）
    let boxes: Vec<_> =
        ui.h.get_all_by_role(egui::accesskit::Role::CheckBox)
            .collect();
    boxes[1].click();
    ui.frames(3);
    ui.h.get_by_label("選んだ3か所を置換").click();
    ui.frames(4);
    assert_eq!(ui.text(), "foo\nbar bar");
    assert_eq!(ui.saved("a.md"), "foo\nbar bar");
    assert_eq!(ui.saved("b.md"), "bar");
    ui.h.get_by_label("2件のノートをまとめて元に戻す").click();
    ui.frames(4);
    assert_eq!(ui.text(), "foo\nfoo foo");
    assert_eq!(ui.saved("b.md"), "Foo");
    ui.keys(&[Key::Escape]);
    assert!(ui.app().replace_all.is_none());
}

#[test]
fn shortcuts_can_be_changed() {
    let mut ui = Ui::with(&[("a.md", "x")], |c| {
        c.shortcuts
            .insert("ToggleRight".into(), "Ctrl+Shift+S".into());
        c.shortcuts.insert("ToggleGraph".into(), String::new());
    });
    ui.end("a.md");
    let right = ui.app().cfg.show_right;
    ui.key(CTRL, Key::J);
    assert_eq!(ui.app().cfg.show_right, right);
    // 保存（Ctrl+S）より先に、修飾キーの多いほうに当たる
    ui.key(CTRL_SHIFT, Key::S);
    assert_eq!(ui.app().cfg.show_right, !right);
    ui.key(CTRL, Key::G);
    assert!(!ui.app().show_graph);

    // 設定の画面で割り当てる。待っている間のキーは、その操作にならない
    ui.key(CTRL, Key::Comma);
    let wait = |ui: &mut Ui| {
        let view = ui.app().settings.as_mut().expect("open");
        view.shortcuts.wait_for(Command::ToggleGraph);
        ui.frames(1);
    };
    wait(&mut ui);
    ui.key(CTRL, Key::Z);
    ui.key(CTRL_SHIFT, Key::K);
    assert_eq!(ui.app().cfg.shortcuts["ToggleGraph"], "Ctrl+Shift+K");
    // Esc は、待つのをやめるだけ（画面は閉じない）
    wait(&mut ui);
    ui.keys(&[Key::Escape]);
    assert!(ui.app().settings.is_some());
    ui.keys(&[Key::Escape]);
    assert!(ui.app().settings.is_none());
    ui.key(CTRL_SHIFT, Key::K);
    assert!(ui.app().show_graph);
}

#[test]
fn plain_search_terms() {
    assert_eq!(plain_term("rust"), "rust");
    assert_eq!(plain_term("\"a b\""), "a b");
    for q in ["tag:x", "a b", "-a", "/x/"] {
        assert_eq!(plain_term(q), "", "{q}");
    }
}

mod files {
    use super::*;

    impl Ui {
        /// 一覧の行の場所（ノートを開いているとタブにも同じ名前があるので、左側のものを探す）
        fn row(&self, name: &str) -> egui::Pos2 {
            self.h
                .query_all_by_label(name)
                .map(|n| n.rect())
                .find(|r| r.right() < 320.0 && r.top() > 50.0)
                .unwrap_or_else(|| panic!("{name} が一覧に無い"))
                .center()
        }

        fn listed(&self, name: &str) -> bool {
            self.h
                .query_all_by_label(name)
                .any(|n| n.rect().right() < 320.0 && n.rect().top() > 50.0)
        }

        fn click(&mut self, name: &str, modifiers: Modifiers) {
            let pos = self.row(name);
            self.h.event(egui::Event::PointerMoved(pos));
            self.h.event(egui::Event::ModifiersChanged(modifiers));
            for pressed in [true, false] {
                self.h.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                });
                self.frames(1);
            }
            self.h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
            self.settle();
        }

        /// アニメーションが終わるまで進める
        fn settle(&mut self) {
            self.frames(40);
        }

        fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
            self.h.drag_at(from);
            self.frames(1);
            for t in [0.3, 0.7, 1.0] {
                self.h.hover_at(from + (to - from) * t);
                self.frames(1);
            }
            self.frames(1);
            self.h.drop_at(to);
            self.settle();
        }

        fn exists(&self, path: &str) -> bool {
            self.dir.path().join(path).exists()
        }
    }

    #[derive(Debug)]
    struct File(PathBuf);

    impl egui::DroppedFile for File {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn dragging_moves_and_keeps_links() {
        let mut ui = Ui::new(&[
            ("a.md", "[m](b.md)"),
            ("b.md", "本文"),
            ("c.md", ""),
            ("箱/x.md", ""),
        ]);
        ui.open("b.md", 0);
        let (b, dir) = (ui.row("b"), ui.row("箱"));
        ui.drag(b, dir);
        assert!(ui.exists("箱/b.md") && !ui.exists("b.md"));
        assert_eq!(ui.paths(), ["箱/b.md"]);
        assert_eq!(
            ui.app().vault.as_ref().unwrap().note("a.md").unwrap().text,
            "[m](箱/b.md)"
        );
        // 選んだものは、まとめて動く。何もない所に落とすと、いちばん上に移る
        ui.click("a", Modifiers::COMMAND);
        ui.click("c", Modifiers::COMMAND);
        assert_eq!(ui.paths(), ["箱/b.md"], "選んだだけでは開かない");
        let (c, dir) = (ui.row("c"), ui.row("箱"));
        ui.drag(c, dir);
        assert!(ui.exists("箱/a.md") && ui.exists("箱/c.md"));
        assert!(ui.app().files.selected.is_empty());
        let b = ui.row("b");
        ui.drag(b, egui::pos2(150.0, 700.0));
        assert!(ui.exists("b.md") && !ui.exists("箱/b.md"));
        // 同じ名前があれば、何も動かない
        std::fs::write(ui.dir.path().join("箱/b.md"), "別").unwrap();
        let (b, dir) = (ui.row("b"), ui.row("箱"));
        ui.drag(b, dir);
        assert!(ui.exists("b.md"));
        assert_eq!(
            std::fs::read_to_string(ui.dir.path().join("箱/b.md")).unwrap(),
            "別"
        );
    }

    #[test]
    fn clicks_select_ranges() {
        let mut ui = Ui::new(&[("a.md", ""), ("b.md", ""), ("c.md", ""), ("d/x.md", "")]);
        let picked = |ui: &mut Ui| {
            let list: Vec<String> = ui.app().files.selected.iter().cloned().collect();
            list.join(" ")
        };
        ui.click("a", Modifiers::NONE);
        assert_eq!(ui.paths(), ["a.md"]);
        ui.click("c", Modifiers::SHIFT);
        assert_eq!(picked(&mut ui), "a.md b.md c.md");
        ui.click("b", Modifiers::COMMAND);
        assert_eq!(picked(&mut ui), "a.md c.md");
        // フォルダは、選ぶだけで開かない
        ui.click("d", Modifiers::COMMAND);
        assert_eq!(picked(&mut ui), "a.md c.md d");
        assert!(!ui.listed("x"));
        ui.click("d", Modifiers::NONE);
        assert_eq!(picked(&mut ui), "");
        assert!(ui.listed("x"));
        assert_eq!(ui.paths(), ["a.md"]);
    }

    #[test]
    fn opening_a_note_reveals_it() {
        let files = [("a.md", ""), ("d/e/x.md", "")];
        let mut ui = Ui::new(&files);
        assert!(!ui.listed("x"));
        ui.open("d/e/x.md", 0);
        ui.settle();
        assert!(ui.listed("x"));
        let mut ui = Ui::with(&files, |c| c.reveal_active = false);
        ui.open("d/e/x.md", 0);
        ui.settle();
        assert!(!ui.listed("x"));
    }

    #[test]
    fn sorted_by_name_or_time() {
        let mut ui = Ui::new(&[("a.md", ""), ("b.md", ""), ("c.png", "")]);
        for (path, secs) in [("a.md", 200), ("b.md", 300), ("c.png", 100)] {
            let file = std::fs::File::options()
                .write(true)
                .open(ui.dir.path().join(path))
                .unwrap();
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        }
        let app = ui.app();
        app.vault.as_mut().unwrap().rescan();
        app.generation += 1;
        let mut order = |sort: FileSort| {
            ui.app().cfg.file_sort = sort;
            ui.frames(2);
            let mut names = ["a", "b", "c.png"];
            names.sort_by(|a, b| ui.row(a).y.total_cmp(&ui.row(b).y));
            names.join(" ")
        };
        assert_eq!(order(FileSort::Name), "a b c.png");
        assert_eq!(order(FileSort::NameDesc), "c.png b a");
        assert_eq!(order(FileSort::Modified), "b a c.png");
        assert_eq!(order(FileSort::ModifiedAsc), "c.png a b");
    }

    #[test]
    fn files_dropped_from_the_os() {
        let mut ui = Ui::new(&[("a.md", "前後"), ("箱/x.md", "")]);
        let out = tempfile::tempdir().unwrap();
        let pic = out.path().join("図.png");
        std::fs::write(&pic, "png").unwrap();
        let drop_file = |ui: &mut Ui, pos: Option<egui::Pos2>| {
            let file = std::sync::Arc::new(File(pic.clone()));
            ui.h.input_mut().dropped_files.push(file);
            ui.frames(1);
            match pos {
                Some(pos) => ui.h.event(egui::Event::PointerMoved(pos)),
                // ポインタの場所が届かなければ、しばらく待ってから、本文に落ちたものとして扱う
                None => std::thread::sleep(Duration::from_millis(550)),
            }
            ui.settle();
        };
        ui.open("a.md", "前".len());
        drop_file(&mut ui, None);
        assert_eq!(ui.text(), "前![[図.png]]後");
        assert!(ui.exists("図.png"));
        // 同名があれば、番号を付ける
        drop_file(&mut ui, Some(egui::pos2(700.0, 400.0)));
        assert_eq!(ui.text(), "前![[図.png]]![[図 1.png]]後");
        // 一覧のフォルダの上なら、そこに写すだけ
        let dir = ui.row("箱");
        drop_file(&mut ui, Some(dir));
        assert!(ui.exists("箱/図.png"));
        assert_eq!(ui.text(), "前![[図.png]]![[図 1.png]]後");
    }
}

const CANVAS: &str = r#"{"nodes":[
{"id":"g","type":"group","label":"計画","x":-20,"y":-20,"width":600,"height":100},
{"id":"t","type":"text","text":"**買う**もの","x":0,"y":0,"width":200,"height":60},
{"id":"n","type":"file","file":"b.md","x":300,"y":0,"width":200,"height":60},
{"id":"u","type":"link","url":"https://example.com/","x":0,"y":300,"width":200,"height":60}],
"edges":[{"id":"e","fromNode":"t","toNode":"n","label":"次に"}]}"#;

fn canvas_ui() -> Ui {
    let mut ui = Ui::new(&[("b.md", "本文"), ("c.canvas", CANVAS)]);
    let view = crate::canvas_view::CanvasView::new("c.canvas".into());
    ui.app().canvas_view = Some(view);
    ui.frames(3);
    ui
}

/// いまキーの相手になっているものの、読み上げる名前と説明
fn spoken(ui: &Ui) -> (String, String) {
    use egui_kittest::kittest::NodeT;
    let node = (ui.h.root().children_recursive()).find(|n| n.accesskit_node().is_focused());
    node.map_or_else(Default::default, |n| {
        let n = n.accesskit_node();
        let about = n.data().description().unwrap_or_default().to_string();
        (n.label().unwrap_or_default(), about)
    })
}

/// 図の中へ、Tab で入る
fn tab_into(ui: &mut Ui, first: &str) {
    for _ in 0..80 {
        ui.key(Modifiers::NONE, Key::Tab);
        ui.frames(2);
        if spoken(ui).0.starts_with(first) {
            return;
        }
    }
    panic!("{first} に Tab で入れない（いまは {:?}）", spoken(ui));
}

#[test]
fn canvas_is_walked_with_keys() {
    let mut ui = canvas_ui();
    tab_into(&mut ui, "グループ: 計画");
    let step = |ui: &mut Ui, key| {
        ui.key(Modifiers::NONE, key);
        ui.frames(2);
        spoken(ui)
    };
    let (name, about) = step(&mut ui, Key::ArrowDown);
    assert_eq!(name, "カード: 買うもの");
    assert_eq!(about, "「グループ: 計画」の中、「ノート: b」へつながる");
    assert_eq!(step(&mut ui, Key::ArrowRight).0, "ノート: b");
    assert_eq!(
        step(&mut ui, Key::ArrowDown).0,
        "リンク: https://example.com/"
    );
    let line = "線 次に: 「カード: 買うもの」から「ノート: b」";
    assert_eq!(step(&mut ui, Key::ArrowDown).0, line);
    // 端では止まる
    assert_eq!(step(&mut ui, Key::ArrowDown).0, line);
    assert_eq!(step(&mut ui, Key::Home).0, "グループ: 計画");

    // Enter で書き換え、Esc で元のカードに戻る
    step(&mut ui, Key::ArrowDown);
    step(&mut ui, Key::Enter);
    ui.typing("新しい");
    assert_eq!(step(&mut ui, Key::Escape).0, "カード: 買うもの新しい");
    // 消しても、続けて選べる
    ui.key(Modifiers::NONE, Key::Delete);
    ui.frames(3);
    assert_eq!(spoken(&ui).0, "グループ: 計画");
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.frames(3);

    // ノートは Enter で開く
    step(&mut ui, Key::Home);
    step(&mut ui, Key::ArrowDown);
    assert_eq!(step(&mut ui, Key::ArrowDown).0, "ノート: b");
    step(&mut ui, Key::Enter);
    assert_eq!(ui.text(), "本文");
}

#[test]
fn canvas_items_do_not_block_the_mouse() {
    use egui_kittest::kittest::{NodeT, Queryable as _};
    let mut ui = canvas_ui();
    let center = |ui: &Ui, name: &str| {
        let r = ui.h.get_by_label(name).accesskit_node().bounding_box();
        let r = r.expect("場所");
        egui::pos2((r.x0 + r.x1) as f32 / 2.0, (r.y0 + r.y1) as f32 / 2.0)
    };
    // キーで選んでいるカードを、マウスで動かせる
    tab_into(&mut ui, "グループ: 計画");
    ui.key(Modifiers::NONE, Key::ArrowDown);
    ui.frames(2);
    let from = center(&ui, "カード: 買うもの");
    let to = from + egui::vec2(0.0, 80.0);
    ui.h.drag_at(from);
    ui.frames(2);
    ui.h.hover_at(to);
    ui.frames(2);
    ui.h.drop_at(to);
    ui.frames(3);
    let moved = center(&ui, "カード: 買うもの") - from;
    assert!((moved - (to - from)).length() < 2.0, "{moved:?}");
    // マウスで選んだものから、キーで続けられる
    let link = center(&ui, "リンク: https://example.com/");
    ui.h.drag_at(link);
    ui.h.drop_at(link);
    ui.frames(4);
    assert_eq!(spoken(&ui).0, "リンク: https://example.com/");
}

#[test]
fn graph_is_walked_with_keys() {
    use egui_kittest::kittest::Queryable as _;
    let mut ui = Ui::new(&[("a.md", "[[b]] [[c]]"), ("b.md", "[[c]]"), ("c.md", "")]);
    ui.end("a.md");
    let ctx = ui.h.ctx.clone();
    ui.app().run(Command::ToggleGraph, &ctx);
    ui.frames(3);
    // 矢印キーで入ると、開いているノートから始まる
    ui.key(Modifiers::NONE, Key::ArrowDown);
    ui.frames(2);
    assert_eq!(spoken(&ui).0, "a、リンク 2 件");
    assert_eq!(spoken(&ui).1, "つながり: b、c");
    ui.key(Modifiers::NONE, Key::ArrowDown);
    ui.frames(2);
    assert_eq!(spoken(&ui).0, "b、リンク 2 件");
    // 選んでいないものも、読み上げソフトから直接押せる
    ui.h.get_by_label("c、リンク 2 件").click_accesskit();
    ui.frames(3);
    let app = ui.app();
    assert_eq!(app.tabs[app.active].path, "c.md");
}

/// 押せるものと入力欄で、読み上げる名前（文字か数字を含むもの）の無いもの
fn unnamed(ui: &Ui) -> Vec<String> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let named = |s: Option<String>| s.is_some_and(|s| s.chars().any(char::is_alphanumeric));
    let mut out = Vec::new();
    for node in ui.h.root().children_recursive() {
        let node = node.accesskit_node();
        let role = node.role();
        // 文字を見せるだけのものは、その文字が読まれる
        let control = matches!(
            role,
            Role::Button
                | Role::CheckBox
                | Role::RadioButton
                | Role::ComboBox
                | Role::Link
                | Role::Slider
                | Role::SpinButton
                | Role::TextInput
                | Role::MultilineTextInput
        );
        if control && !named(node.label()) && !(role == Role::ComboBox && named(node.value())) {
            let (label, at) = (node.label().unwrap_or_default(), node.data().bounds());
            out.push(format!("{role:?} {label:?} {at:?}"));
        }
    }
    out
}

#[test]
fn controls_have_names_for_screen_readers() {
    use egui_kittest::kittest::Queryable as _;
    let mut ui = Ui::new(&[
        (
            "a.md",
            "---\nk: 1\nd: 2026-01-01T10:00\ntags: [x]\n---\n# 見出し\n\n- [ ] する [[b]]\n",
        ),
        ("b.md", "[[a]] a"),
        ("d/c.md", ""),
        ("x.png", ""),
    ]);
    let ctx = ui.h.ctx.clone();
    ui.end("a.md");
    assert_eq!(unnamed(&ui), Vec::<String>::new(), "本文");
    // 自分で描いたボタン
    ui.h.get_by_label("新しいキャンバスを作る");
    ui.h.get_by_label("クリックで完了にする");
    let settings = ui.app().keys.tip("設定", Command::Settings);
    ui.h.get_by_label(&settings);
    ui.h.get_by_label("aを閉じる");
    for tab in [
        LeftTab::Search,
        LeftTab::Tags,
        LeftTab::Tasks,
        LeftTab::Bookmarks,
    ] {
        ui.app().left_tab = tab;
        ui.frames(3);
        assert_eq!(unnamed(&ui), Vec::<String>::new(), "左サイドバー");
    }
    ui.app().run(Command::Replace, &ctx);
    ui.frames(3);
    assert_eq!(unnamed(&ui), Vec::<String>::new(), "検索バー");
    ui.app().run(Command::Palette, &ctx);
    ui.frames(3);
    assert_eq!(unnamed(&ui), Vec::<String>::new(), "コマンドパレット");
    ui.app().palette = None;
    for command in [
        Command::Settings,
        Command::ReplaceAll,
        Command::NewNote,
        Command::InsertTable,
        Command::UnusedFiles,
        Command::ToggleGraph,
    ] {
        ui.app().settings = None;
        ui.app().replace_all = None;
        ui.app().unused = None;
        ui.app().dialog = None;
        ui.app().run(command, &ctx);
        ui.frames(3);
        if command == Command::ReplaceAll {
            ui.app().open_replace_all("a".into());
            ui.frames(3);
        }
        assert_eq!(unnamed(&ui), Vec::<String>::new(), "{command:?}");
    }
}
