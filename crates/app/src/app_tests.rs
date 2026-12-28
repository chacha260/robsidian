//! 画面を出さずにアプリを動かし、入力から保存までの主な流れを確かめる。
//!
//! 描いた結果の見た目は見ない（`.claude/skills/gui-check`）。ここで見るのは、キーを押した後の本文・
//! タブ・ファイルの中身。

use super::*;
use egui_kittest::Harness;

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
