//! ペインとタブ、その中に出すもの（プレビュー・グラフ・スライドなど）。

use super::*;

impl App {
    /// ペインの並びを、開いているタブとアクティブなタブに合わせる（毎回の描画の前）
    pub(super) fn sync_panes(&mut self) {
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
    pub(super) fn focus_pane(&mut self, id: usize) {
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
    pub(super) fn split_pane(&mut self, dir: crate::panes::Dir) {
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
    pub(super) fn close_pane(&mut self, id: usize) {
        if !self.panes.is_split() {
            return;
        }
        self.panes.close(id);
        let to = self.panes.focused;
        self.focus_pane(to);
    }

    /// タブの並び。ドラッグで並べ替えたり、ほかのペインへ移したりできる
    pub(super) fn tab_bar(&mut self, ui: &mut egui::Ui, pane: usize, actions: &mut Vec<Action>) {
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
                    .named(&format!("{}を閉じる", tab.title()))
                    .on_hover_text(self.keys.tip("閉じる", Command::CloseTab))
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
    pub(super) fn node_ui(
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
    pub(super) fn pane_ui(&mut self, ui: &mut egui::Ui, id: usize, actions: &mut Vec<Action>) {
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
                if ui.small_button("×").tip("このペインを閉じる").clicked() {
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
    pub(super) fn view_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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

    /// 固定したタブは閉じない
    pub(super) fn refuse_pinned(&mut self, path: &str) -> bool {
        let pinned = self.panes.pinned.contains(path);
        if pinned {
            self.toast("固定したタブです。閉じるには、タブの右クリックで固定を外してください");
        }
        pinned
    }

    /// 閉じるタブを、開き直せるように覚える
    pub(super) fn remember_closed(&mut self, pane: usize, path: &str) {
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
    pub(super) fn reopen_tab(&mut self) {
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
    pub(super) fn close_others(&mut self, pane: usize, path: &str) {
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

    pub(super) fn close_in(&mut self, pane: usize, idx: usize) {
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

    pub(super) fn close_tab(&mut self, idx: usize) {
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

    pub(super) fn central(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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
                ui.weak(
                    "ドラッグで移動・ホイールで拡大縮小・クリックで開く（矢印キーと Enter でも）",
                );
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
                for (cmd, text) in [
                    (Command::QuickSwitch, "ノートを開く / 作る"),
                    (Command::NewNote, "新規ノート"),
                    (Command::Daily, "今日のデイリーノート"),
                    (Command::SearchAll, "全文検索"),
                    (Command::Palette, "コマンドパレット"),
                ] {
                    if let Some(key) = self.keys.text(cmd) {
                        ui.weak(format!("{key}  {text}"));
                    }
                }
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
    pub(super) fn drop_zone(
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

    pub(super) fn welcome(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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

    pub(super) fn preview_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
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

    /// スライド表示（全画面）。→ / Space / PageDown で次、← / PageUp で前、Home / End、Esc で終わる。
    pub(super) fn slides_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
                    if ui.button("◀").named("前のスライド").clicked() {
                        index = index.saturating_sub(1);
                    }
                    if ui.button("▶").named("次のスライド").clicked() {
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

    /// 保存したワークスペースを開く（今のタブは閉じる）。
    pub(super) fn open_layout(&mut self, name: &str) {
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
}

pub(super) fn set_pane(id: usize) -> usize {
    PANE.with(|p| p.replace(id))
}

/// ペインの間でタブをドラッグするときの荷物（ノート, 元のペイン）
#[derive(Clone)]
pub(super) struct TabDrag(String, usize);
