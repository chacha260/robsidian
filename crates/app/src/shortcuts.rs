//! ショートカットの割り当て。設定には、既定と違うものだけを（コマンドの id → キー）で残す。

use crate::commands::{Command, COMMANDS};
use crate::config::Features;
use crate::external::{is_mac, key_name, parse_key};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, RichText};
use std::collections::BTreeMap;

/// コマンドの id → キー（`Ctrl+Shift+K`）。空文字は「割り当てなし」
pub type Overrides = BTreeMap<String, String>;

/// `COMMANDS` と同じ順の、今のキー
#[derive(Default)]
pub struct Keys {
    keys: Vec<Option<KeyboardShortcut>>,
    /// 調べる順（修飾キーの多い順。Ctrl+P が Ctrl+Shift+P を先に取らないように）
    order: Vec<usize>,
}

fn default_key(i: usize) -> Option<KeyboardShortcut> {
    COMMANDS[i].2.map(|(m, k)| KeyboardShortcut::new(m, k))
}

impl Keys {
    pub fn new(overrides: &Overrides) -> Self {
        let keys: Vec<_> = (0..COMMANDS.len())
            .map(|i| match overrides.get(&COMMANDS[i].0.id()) {
                Some(spec) if spec.is_empty() => None,
                // 読めないものは既定に戻す（手で書き換えた設定など）
                Some(spec) => parse_key(spec)
                    .filter(|k| refused(*k).is_none())
                    .or_else(|| default_key(i)),
                None => default_key(i),
            })
            .collect();
        let count = |k: &KeyboardShortcut| {
            let m = k.modifiers;
            usize::from(m.shift) + usize::from(m.alt) + usize::from(m.command)
        };
        let mut order: Vec<usize> = (0..keys.len()).filter(|&i| keys[i].is_some()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(keys[i].as_ref().map_or(0, count)));
        Self { keys, order }
    }

    pub fn at(&self, index: usize) -> Option<KeyboardShortcut> {
        self.keys.get(index).copied().flatten()
    }

    /// 押されたキーと突き合わせる順の (コマンド, キー)
    pub fn iter(&self) -> impl Iterator<Item = (Command, KeyboardShortcut)> + '_ {
        let of = |&i: &usize| self.keys[i].map(|k| (COMMANDS[i].0, k));
        self.order.iter().filter_map(of)
    }

    /// そのコマンドのキーの表示（`Ctrl+P`）。割り当てが無ければ None
    pub fn text(&self, command: Command) -> Option<String> {
        let i = COMMANDS.iter().position(|c| c.0 == command)?;
        self.at(i).map(key_name)
    }

    /// 説明の後ろに、今のキーを付ける（`グラフビュー（Ctrl+G）`）
    pub fn tip(&self, text: &str, command: Command) -> String {
        match self.text(command) {
            Some(key) => format!("{text}（{key}）"),
            None => text.to_string(),
        }
    }
}

/// 割り当てられないキーなら、その理由
fn refused(key: KeyboardShortcut) -> Option<&'static str> {
    let m = key.modifiers;
    let function = key.logical_key >= Key::F1 && key.logical_key <= Key::F35;
    if !(m.command || m.alt || function) {
        return Some("Ctrl か Alt と組み合わせるか、F1 などのキーにしてください");
    }
    let edit = [Key::A, Key::C, Key::V, Key::X, Key::Y, Key::Z];
    let plain_paste = m.shift && key.logical_key == Key::V;
    if m.command && !m.alt && !plain_paste && edit.contains(&key.logical_key) {
        return Some("コピーや「元に戻す」などの、文字の編集に使うキーです");
    }
    None
}

/// 押されたキーを、割り当てに使う形にする。修飾キーだけなら None
fn pressed(event: &egui::Event) -> Option<KeyboardShortcut> {
    match event {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers: m,
            ..
        } => {
            // macOS の Control は割り当てに使えない（設定では Cmd を Ctrl と書くため）
            let mut mods = Modifiers::NONE;
            for (on, one) in [
                (m.command, Modifiers::COMMAND),
                (m.shift, Modifiers::SHIFT),
                (m.alt, Modifiers::ALT),
            ] {
                if on {
                    mods = mods.plus(one);
                }
            }
            Some(KeyboardShortcut::new(mods, *key))
        }
        // これらのキーは、押したキーではなく操作として届く
        egui::Event::Copy => Some(KeyboardShortcut::new(Modifiers::COMMAND, Key::C)),
        egui::Event::Cut => Some(KeyboardShortcut::new(Modifiers::COMMAND, Key::X)),
        egui::Event::Paste(_) => Some(KeyboardShortcut::new(Modifiers::COMMAND, Key::V)),
        _ => None,
    }
}

/// 設定画面の「ショートカット」
#[derive(Default)]
pub struct Editor {
    /// 組み込みでないコマンド（ユーザーコマンドとプラグイン）のキーと名前
    pub others: Vec<(KeyboardShortcut, String)>,
    filter: String,
    /// キーを押すのを待っているコマンド（`COMMANDS` の番号）
    waiting: Option<usize>,
    /// 割り当てられなかった理由
    message: Option<String>,
}

impl Editor {
    /// `command` のキーを押すのを待つ
    #[cfg(test)]
    pub fn wait_for(&mut self, command: Command) {
        self.waiting = COMMANDS.iter().position(|c| c.0 == command);
    }

    /// 待っている間に押されたキーを、ほかの部品より先に受け取る（Esc で画面を閉じないように）。
    /// 割り当てを変えたら真
    pub fn capture(&mut self, ctx: &egui::Context, overrides: &mut Overrides) -> bool {
        let Some(i) = self.waiting else { return false };
        let mut got = None;
        ctx.input_mut(|input| {
            input.events.retain(|e| {
                let key = pressed(e);
                let take = key.is_some() || matches!(e, egui::Event::Text(_));
                got = got.or(key);
                !take
            });
        });
        let Some(key) = got else { return false };
        self.message = None;
        if key == KeyboardShortcut::new(Modifiers::NONE, Key::Escape) {
            self.waiting = None;
            return false;
        }
        if let Some(why) = refused(key) {
            self.message = Some(format!("{} は使えません。{why}", key_name(key)));
            return false;
        }
        self.waiting = None;
        set(overrides, i, Some(key));
        true
    }

    /// 一覧を描く。割り当てを変えたら真
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        overrides: &mut Overrides,
        features: &Features,
    ) -> bool {
        let keys = Keys::new(overrides);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("コマンドかキーで絞り込み")
                    .desired_width(260.0),
            );
            if ui
                .add_enabled(
                    !overrides.is_empty(),
                    egui::Button::new("すべて既定に戻す").small(),
                )
                .clicked()
            {
                overrides.clear();
                changed = true;
            }
        });
        if let Some(m) = &self.message {
            ui.colored_label(ui.visuals().warn_fg_color, m);
        }
        let words = self.filter.to_lowercase();
        for (i, (command, label, _)) in COMMANDS.iter().enumerate() {
            let key = keys.at(i);
            let shown = key.map(key_name);
            let hay = format!(
                "{label} {} {}",
                command.keywords(),
                shown.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            if !command.enabled(features) || !words.split_whitespace().all(|w| hay.contains(w)) {
                continue;
            }
            ui.horizontal(|ui| {
                let text = if self.waiting == Some(i) {
                    RichText::new("キーを押す… Esc で中止").color(ui.visuals().warn_fg_color)
                } else {
                    match &shown {
                        Some(k) => RichText::new(k),
                        None => RichText::new("なし").weak(),
                    }
                };
                let button = egui::Button::new(text).min_size(egui::vec2(150.0, 0.0));
                let button = ui
                    .add(button)
                    .on_hover_text(format!("「{label}」のキーを変える"));
                if button.clicked() {
                    self.waiting = (self.waiting != Some(i)).then_some(i);
                    self.message = None;
                    // 押したキーが、ボタンの操作（スペースや Enter）にならないように
                    button.surrender_focus();
                }
                if key.is_some()
                    && ui
                        .small_button("×")
                        .on_hover_text("割り当てを外す")
                        .clicked()
                {
                    set(overrides, i, None);
                    changed = true;
                }
                if overrides.contains_key(&command.id()) {
                    let default = default_key(i).map_or("なし".to_string(), key_name);
                    if ui
                        .small_button("既定に戻す")
                        .on_hover_text(format!("既定: {default}"))
                        .clicked()
                    {
                        overrides.remove(&command.id());
                        changed = true;
                    }
                }
                ui.add(egui::Label::new(*label).truncate());
            });
            if let Some(same) = key.map(|k| same_key(&keys, i, k, features, &self.others)) {
                if !same.is_empty() {
                    let text = format!("　同じキー: {}", same.join("、"));
                    ui.colored_label(ui.visuals().warn_fg_color, text);
                }
            }
        }
        changed
    }
}

/// `COMMANDS[i]` のキーを変える。既定と同じなら、設定には残さない
fn set(overrides: &mut Overrides, i: usize, key: Option<KeyboardShortcut>) {
    let id = COMMANDS[i].0.id();
    if key == default_key(i) {
        overrides.remove(&id);
    } else {
        overrides.insert(id, key.map_or_else(String::new, spec));
    }
}

/// 設定に残す書き方。OS によらず Ctrl と書く（macOS では Cmd になる）
fn spec(key: KeyboardShortcut) -> String {
    let m = key.modifiers;
    let mut out = String::new();
    for (on, name) in [(m.command, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")] {
        if on {
            out.push_str(name);
        }
    }
    out + key.logical_key.name()
}

/// 同じキーを使っている、ほかのもの
fn same_key(
    keys: &Keys,
    i: usize,
    key: KeyboardShortcut,
    features: &Features,
    others: &[(KeyboardShortcut, String)],
) -> Vec<String> {
    let mut out: Vec<String> = (COMMANDS.iter().enumerate())
        .filter(|(j, c)| *j != i && c.0.enabled(features) && keys.at(*j) == Some(key))
        .map(|(_, c)| c.1.to_string())
        .collect();
    out.extend(others.iter().filter(|o| o.0 == key).map(|o| o.1.clone()));
    // 編集画面のキーは、ここで割り当てたほうが先に効く
    if key.modifiers == Modifiers::COMMAND {
        let edit = match key.logical_key {
            Key::B => Some("太字"),
            Key::I => Some("斜体"),
            Key::L => Some("チェックボックス"),
            _ => None,
        };
        out.extend(edit.map(|e| format!("{e}（編集画面では効かなくなります）")));
    }
    let zoom = [Key::Plus, Key::Equals, Key::Minus, Key::Num0];
    if key.modifiers == Modifiers::COMMAND && zoom.contains(&key.logical_key) {
        out.push("画面の拡大縮小".to_string());
    }
    if is_mac() && key == KeyboardShortcut::new(Modifiers::COMMAND, Key::Q) {
        out.push("アプリの終了".to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(c: Command) -> usize {
        COMMANDS.iter().position(|x| x.0 == c).unwrap()
    }

    #[test]
    fn overrides_are_read_and_written() {
        let mut o = Overrides::new();
        let graph = index(Command::ToggleGraph);
        assert_eq!(Keys::new(&o).at(graph), default_key(graph));
        let new = parse_key("ctrl+alt+k").unwrap();
        set(&mut o, graph, Some(new));
        assert_eq!(o["ToggleGraph"], "Ctrl+Alt+K");
        assert_eq!(Keys::new(&o).at(graph), Some(new));
        set(&mut o, graph, None);
        assert_eq!(Keys::new(&o).at(graph), None);
        // 既定に戻すと、設定には残らない
        set(&mut o, graph, default_key(graph));
        assert!(o.is_empty());
        // 読めない書き方と、文字を打てなくなるキーは無視する
        for bad in ["ctrl+", "nokey", "G", "ctrl+z"] {
            o.insert("ToggleGraph".into(), bad.into());
            assert_eq!(Keys::new(&o).at(graph), default_key(graph), "{bad}");
        }
    }

    #[test]
    fn every_key_survives_a_round_trip() {
        let mods = Modifiers::COMMAND
            .plus(Modifiers::ALT)
            .plus(Modifiers::SHIFT);
        for &k in Key::ALL {
            let key = KeyboardShortcut::new(mods, k);
            assert_eq!(parse_key(&spec(key)), Some(key), "{}", k.name());
        }
    }

    #[test]
    fn defaults_do_not_overlap() {
        let keys = Keys::new(&Overrides::new());
        for (i, _) in COMMANDS.iter().enumerate() {
            if let Some(k) = keys.at(i) {
                assert_eq!(refused(k), None, "{}", COMMANDS[i].1);
                let same = same_key(&keys, i, k, &Features::default(), &[]);
                assert!(same.is_empty(), "{} {same:?}", COMMANDS[i].1);
            }
        }
    }

    /// id は設定に残るので、変えると利用者の割り当てが効かなくなる。足すのはよいが、変えない
    #[test]
    fn ids_do_not_change() {
        let ids: Vec<String> = COMMANDS.iter().map(|c| c.0.id()).collect();
        let known = include_str!("shortcut_ids.txt");
        for id in known.lines() {
            assert!(ids.iter().any(|i| i == id), "無くなった id: {id}");
        }
        for id in &ids {
            assert!(
                known.lines().any(|k| k == id),
                "shortcut_ids.txt に足す: {id}"
            );
        }
        let unique: std::collections::BTreeSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
    }
}
