//! ユーザーコマンド・プラグイン・git の実行と、結果の反映。

use super::*;

impl App {
    /// 設定ファイルの更新の確認と、実行中のコマンド・gitの結果の受け取り。
    pub(super) fn poll_external(&mut self, ctx: &egui::Context) {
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
    pub(super) fn run_user(&mut self, i: usize, ctx: &egui::Context) {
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

    /// プラグインのコマンドを実行する。未許可なら、先に許可を求める。
    pub(super) fn run_plugin(&mut self, pi: usize, ci: usize, ctx: &egui::Context) {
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
    pub(super) fn poll_plugins(&mut self, root: &std::path::Path, ctx: &egui::Context) {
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
    pub(super) fn answer_plugin(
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
    pub(super) fn finish_plugin(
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
    pub(super) fn apply_plugin_edit(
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
    pub(super) fn prepare_user(
        &mut self,
        cmd: UserCommand,
        ctx: &egui::Context,
    ) -> Option<external::Request> {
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
    pub(super) fn finish_job(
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
}
