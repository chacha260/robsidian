//! ダイアログ・コマンドパレットなど、手前に重ねて出すもの。

use super::*;

impl App {
    pub(super) fn open_history(&mut self, path: &str) {
        if let Some(vault) = &self.vault {
            self.history = Some(HistoryView::new(vault.root(), path, self.git.repo));
        }
    }

    /// ユーザーコマンドの許可と、gitのコミットメッセージの入力。
    pub(super) fn external_ui(&mut self, ctx: &egui::Context) {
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
            let r = ui.add(edit).named("コミットメッセージ");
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

    /// vault 全体の置換を開く。`text` は検索の欄に入れておく文字
    pub(super) fn open_replace_all(&mut self, text: String) {
        // 開いているノートの、まだ保存していない編集も対象にする
        self.save_all();
        self.replace_all = Some(ReplaceView::new(text));
    }

    pub(super) fn replace_all_ui(&mut self, ctx: &egui::Context) {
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

    pub(super) fn unused_ui(&mut self, ctx: &egui::Context) {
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

    pub(super) fn history_ui(&mut self, ctx: &egui::Context) {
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

    pub(super) fn settings_ui(&mut self, ctx: &egui::Context) {
        let Some(view) = self.settings.as_mut() else {
            return;
        };
        let note = self.tabs.get(self.active).map(|t| t.path.as_str());
        let before = self.cfg.history_limits();
        let features_before = self.cfg.features;
        // 組み込みでないコマンドのキー（重なりを知らせるため）
        let other_keys = &mut view.shortcuts.others;
        other_keys.clear();
        for (cmd, key) in self.user_cmds.list.iter().zip(&self.user_cmds.keys) {
            other_keys.extend(key.map(|k| (k, format!("ユーザーコマンド「{}」", cmd.name))));
        }
        for &(pi, ci, key) in &self.plugins.keys {
            let m = &self.plugins.list[pi].manifest;
            other_keys.push((key, format!("{}「{}」", m.name, m.command[ci].name)));
        }
        let out = view.show(
            ctx,
            &mut self.cfg,
            crate::settings::Env {
                vault: self.vault.as_ref(),
                current_note: note,
                font_in_use: self.font_in_use.as_deref(),
                plugins: &self.plugins,
                updates: &self.updates,
            },
        );
        if out.check_updates {
            self.updates.check_now(ctx);
        }
        if out.keys {
            self.keys = crate::shortcuts::Keys::new(&self.cfg.shortcuts);
        }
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

    pub(super) fn palette_ui(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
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
                    ui.add(edit).named(hint).request_focus();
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
                                    let label = COMMANDS[*ci].1;
                                    ui.horizontal(|ui| {
                                        let r = ui.selectable_label(selected, label);
                                        if let Some(k) = self.keys.at(*ci) {
                                            ui.weak(external::key_name(k));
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
                                            ui.weak(external::key_name(k));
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
                                            ui.weak(external::key_name(k));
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

    pub(super) fn dialog_ui(&mut self, ctx: &egui::Context) {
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
                let response = ui.add(edit).named(title);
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
                        ui.add(egui::DragValue::new(columns).range(1..=30)).named("列");
                        ui.end_row();
                        ui.label("行（見出しを除く）");
                        ui.add(egui::DragValue::new(rows).range(0..=200)).named("行（見出しを除く）");
                        ui.end_row();
                    });
                    ui.weak("表の中では、Tab で次のセル、Enter で下のセルへ移ります");
                }
                Dialog::SaveSearch { name, query } => {
                    input(ui, "検索を残す", "名前（同じ名前なら上書き）", name);
                    ui.add_space(4.0);
                    ui.weak("条件");
                    ui.add(TextEdit::singleline(query).desired_width(f32::INFINITY)).named("条件");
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

    pub(super) fn toast_ui(&mut self, ctx: &egui::Context) {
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

/// まとめて扱うものの一覧（長ければ途中まで）
pub(super) fn path_list(ui: &mut egui::Ui, paths: &[String]) {
    for path in paths.iter().take(8) {
        ui.weak(path);
    }
    if paths.len() > 8 {
        ui.weak(format!("ほか{}件", paths.len() - 8));
    }
}
