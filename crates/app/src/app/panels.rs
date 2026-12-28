//! 左右のサイドバー・リボン・ツールバー・ステータスバー。

use super::*;

impl App {
    /// リボン（左端のアイコンの列）。有効なコアプラグインのアイコンを並べ、下端に設定の歯車
    pub(super) fn ribbon_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        use crate::ribbon::{button, Icon};
        let f = self.cfg.features;
        let recording = self.recorder.is_some();
        let keys = &self.keys;
        let tip = |text: &str, cmd| keys.tip(text, cmd);
        let size = 30.0;
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let items: [(bool, Icon, &str, Option<Action>); 11] = [
                (
                    f.quick_switcher,
                    Icon::QuickSwitch,
                    &tip("ノートを開く（クイックスイッチャー）", Command::QuickSwitch),
                    Some(Action::Run(Command::QuickSwitch)),
                ),
                (
                    f.graph,
                    Icon::Graph,
                    &tip("グラフビュー", Command::ToggleGraph),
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
                    &tip("今日のデイリーノート", Command::Daily),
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
                    &tip("コマンドパレット", Command::Palette),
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
                if button(ui, icon, size, active, tip).clicked() {
                    actions.extend(action);
                }
            }
            if f.workspaces {
                let resp = button(ui, Icon::Workspaces, size, None, "ワークスペース");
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
            let tip = tip("設定", Command::Settings);
            if button(ui, Icon::Gear, size, None, &tip).clicked() {
                actions.push(Action::Run(Command::Settings));
            }
        });
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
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
                && crate::ribbon::button(
                    ui,
                    crate::ribbon::Icon::Gear,
                    20.0,
                    None,
                    &self.keys.tip("設定", Command::Settings),
                )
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
            if let Some(tag) = crate::updates::available(&self.cfg) {
                let label = RichText::new(format!("新しい版 {tag}")).color(ui.visuals().hyperlink_color);
                if ui
                    .add(egui::Button::new(label).frame(false))
                    .on_hover_text("クリックで、変わった点とダウンロードのページをブラウザで開く")
                    .clicked()
                {
                    let page = robsidian_core::update::page(tag);
                    ui.ctx().open_url(egui::OpenUrl::new_tab(page));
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

    pub(super) fn left_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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
                    let tab = ui.selectable_value(&mut self.left_tab, t, name);
                    if t == LeftTab::Bookmarks {
                        tab.tip("ブックマーク");
                    }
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
                        .on_hover_text(self.keys.tip("新規ノート", Command::NewNote))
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
                            .on_hover_text(self.keys.tip("デイリーノート", Command::Daily))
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
                let response = ui.add(edit).named("vault全体を検索");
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
                    )
                    .named("タスクを絞り込む");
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
                                if ui.checkbox(&mut done, "").named(&t.task.text).changed() {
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

    pub(super) fn right_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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

    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        use crate::ribbon::{button as icon_button, Icon};
        ui.horizontal(|ui| {
            let on = ui.visuals().selection.bg_fill;
            if icon_button(
                ui,
                Icon::SidebarLeft,
                24.0,
                self.cfg.show_left.then_some(on),
                &self.keys.tip("左サイドバーの表示切替", Command::ToggleLeft),
            )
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
                .on_hover_text(self.keys.tip("表示モードを順に切り替える", Command::ToggleView));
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
                    .on_hover_text(self.keys.tip("グラフビュー", Command::ToggleGraph))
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
                    &self.keys.tip("右サイドバーの表示切替", Command::ToggleRight),
                )
                .clicked()
                {
                    self.cfg.show_right = !self.cfg.show_right;
                }
            });
        });
    }
}

/// 検索の条件が1つの語かフレーズだけなら、その文字。`tag:` や除外などの条件があれば空
pub(super) fn plain_term(query: &str) -> String {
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

/// 言及の文脈を、該当部分だけ目立たせて組む。
pub(super) fn mention_job(ui: &egui::Ui, m: &Mention) -> egui::text::LayoutJob {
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
pub(super) fn search_snippet(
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

#[cfg(test)]
mod tests {
    use super::*;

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
