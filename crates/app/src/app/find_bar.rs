//! ノート内の検索と置換。

use super::*;

impl App {
    /// 検索の一致を、必要なら数え直す。
    pub(super) fn refresh_find(&mut self) {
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
    pub(super) fn find_step(&mut self, forward: bool) {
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

    pub(super) fn replace_current(&mut self, ctx: &egui::Context) {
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

    pub(super) fn replace_all(&mut self, ctx: &egui::Context) {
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

    pub(super) fn find_bar(&mut self, ui: &mut egui::Ui) {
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
                    let query = ui
                        .add(
                            TextEdit::singleline(&mut bar.query.text)
                                .id(egui::Id::unique("find-query"))
                                .hint_text("ノート内を検索")
                                .desired_width(240.0),
                        )
                        .named("ノート内を検索");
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
                        .tip("大文字と小文字を区別");
                    ui.toggle_value(&mut bar.query.regex, ".*")
                        .tip("正規表現（置換で $1 などが使える）");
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
                        .tip("前 (Shift+Enter / Shift+F3)")
                        .clicked()
                    {
                        step = Some(false);
                    }
                    if ui
                        .small_button("↓")
                        .tip(match self.keys.text(Command::FindNext) {
                            Some(k) => format!("次（Enter / {k}）"),
                            None => "次（Enter）".into(),
                        })
                        .clicked()
                    {
                        step = Some(true);
                    }
                    ui.toggle_value(&mut bar.show_replace, "置換")
                        .on_hover_text(self.keys.tip("置換の欄を出す", Command::Replace));
                    if ui.small_button("×").tip("閉じる (Esc)").clicked() {
                        close = true;
                    }
                });
                if bar.show_replace {
                    ui.horizontal(|ui| {
                        let field = ui
                            .add(
                                TextEdit::singleline(&mut bar.replace)
                                    .hint_text("置換後の文字列")
                                    .desired_width(240.0),
                            )
                            .named("置換後の文字列");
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

    pub(super) fn vim_command(&mut self, cmd: vim::Cmd, ctx: &egui::Context) {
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
    pub(super) fn open_find_with(&mut self, query: find::Query, focus: bool) {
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
}
