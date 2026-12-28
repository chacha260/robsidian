//! vault 全体の置換。変わる所を一覧で見せ、外したもの以外をまとめて書き換える。
//!
//! 一覧は条件を変えたときに作る。開いている間に外でノートが変わっても作り直さず、書くときに飛ばす
//! （外したはずの所が、作り直しで選び直されないように）。

use crate::access::Named as _;
use crate::editor::Colors;
use eframe::egui::{self, text::LayoutJob, Color32, RichText, ScrollArea, TextEdit};
use robsidian_core::replace::{self, Change, Hit, NotePlan, Query};
use robsidian_core::Vault;
use std::collections::HashSet;

#[derive(Default)]
pub struct ReplaceView {
    query: Query,
    with: String,
    folder: String,
    /// 一覧を作ったときの条件
    key: Option<(Query, String, String)>,
    plans: Vec<NotePlan>,
    /// 一覧の行: ノートの見出し（None）か、その中の一致の番号
    rows: Vec<(usize, Option<usize>)>,
    /// 外した所（`plans` の番号, 一致の番号）
    off: HashSet<(usize, usize)>,
    error: Option<String>,
    focus: bool,
    /// 直前の置換の結果と、元に戻すための書き換え
    done: Option<(String, Vec<Change>)>,
}

pub enum Outcome {
    Close,
    /// そのノートの行（0始まり）を開く
    Open(String, usize),
    Write(Vec<Change>),
    /// 直前の置換を元に戻す
    Undo(Vec<Change>),
}

impl ReplaceView {
    pub fn new(text: String) -> Self {
        Self {
            query: Query {
                text,
                ..Default::default()
            },
            focus: true,
            ..Default::default()
        }
    }

    /// 書き換えた後に、結果を見せて一覧を作り直す
    pub fn finished(&mut self, message: String, undo: Vec<Change>) {
        self.done = Some((message, undo));
        self.key = None;
    }

    fn refresh(&mut self, vault: &Vault) {
        let key = (self.query.clone(), self.with.clone(), self.folder.clone());
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.off.clear();
        self.error = None;
        self.plans =
            replace::plan(vault, &self.query, &self.with, &self.folder).unwrap_or_else(|e| {
                self.error = Some(e);
                Vec::new()
            });
        self.rows = (self.plans.iter().enumerate())
            .flat_map(|(i, p)| {
                std::iter::once((i, None)).chain((0..p.hits.len()).map(move |j| (i, Some(j))))
            })
            .collect();
        self.key = Some(key);
    }

    fn changes(&self) -> Vec<Change> {
        (self.plans.iter().enumerate())
            .filter_map(|(i, p)| {
                let off = |h: &Hit| {
                    let j = p.hits.partition_point(|x| x.range.start < h.range.start);
                    self.off.contains(&(i, j))
                };
                p.change(|h| !off(h))
            })
            .collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, vault: &Vault, colors: &Colors) -> Option<Outcome> {
        let mut out = None;
        let modal = egui::Modal::new(egui::Id::unique("replace-all")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 80.0).clamp(320.0, 720.0));
            ui.heading("vault 全体で置換");
            ui.add_space(6.0);
            egui::Grid::new("replace-fields")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("検索");
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 90.0).max(120.0);
                        let r = ui
                            .add(TextEdit::singleline(&mut self.query.text).desired_width(width))
                            .named("検索");
                        if std::mem::take(&mut self.focus) {
                            r.request_focus();
                        }
                        ui.toggle_value(&mut self.query.case, "Aa")
                            .tip("大文字小文字を区別する");
                        ui.toggle_value(&mut self.query.regex, ".*")
                            .tip("正規表現（置換で $1 などが使える）");
                    });
                    ui.end_row();
                    ui.label("置換");
                    ui.add(TextEdit::singleline(&mut self.with).desired_width(f32::INFINITY))
                        .named("置換");
                    ui.end_row();
                    ui.label("フォルダ");
                    ui.add(
                        TextEdit::singleline(&mut self.folder)
                            .hint_text("空なら vault のすべて")
                            .desired_width(f32::INFINITY),
                    )
                    .named("フォルダ");
                    ui.end_row();
                });
            self.refresh(vault);
            ui.add_space(6.0);
            let total: usize = self.plans.iter().map(|p| p.hits.len()).sum();
            let picked = total - self.off.len();
            if let Some(e) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, format!("正規表現の誤り: {e}"));
            } else if self.query.text.is_empty() {
                ui.weak("検索する文字を入れてください");
            } else {
                ui.weak(format!(
                    "{}件のノートの{total}か所（{picked}か所を選択中）",
                    self.plans.len()
                ));
            }
            self.list(ui, colors, &mut out);
            if let Some((message, undo)) = &self.done {
                ui.add_space(6.0);
                ui.label(message);
                if !undo.is_empty()
                    && ui
                        .button(format!("{}件のノートをまとめて元に戻す", undo.len()))
                        .on_hover_text("この後で編集したノートは戻しません")
                        .clicked()
                {
                    out = Some(Outcome::Undo(undo.clone()));
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = format!("選んだ{picked}か所を置換");
                if ui
                    .add_enabled(picked > 0, egui::Button::new(label))
                    .clicked()
                {
                    out = Some(Outcome::Write(self.changes()));
                }
                if ui.button("閉じる").clicked() {
                    out = Some(Outcome::Close);
                }
                if vault.history_limits.versions > 0 {
                    ui.weak("書き換える前の内容は、ノートの履歴に残ります");
                }
            });
        });
        if modal.should_close() {
            out = Some(Outcome::Close);
        }
        out
    }

    fn list(&mut self, ui: &mut egui::Ui, colors: &Colors, out: &mut Option<Outcome>) {
        let height = (ui.ctx().content_rect().height() - 360.0).max(100.0);
        let row = ui.spacing().interact_size.y;
        let (plans, off) = (&self.plans, &mut self.off);
        ScrollArea::vertical()
            .max_height(height)
            .auto_shrink([false, true])
            .show_rows(ui, row, self.rows.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for &(i, hit) in &self.rows[range] {
                    let p = &plans[i];
                    ui.horizontal(|ui| {
                        ui.set_height(row);
                        match hit {
                            None => {
                                let n = p.hits.len();
                                let skipped = (0..n).filter(|&j| off.contains(&(i, j))).count();
                                let mut on = skipped < n;
                                let check = egui::Checkbox::without_text(&mut on)
                                    .indeterminate(skipped > 0 && skipped < n);
                                if ui.add(check).named(&p.path).changed() {
                                    // 一部だけ外れているときは、すべて選ぶ
                                    let all = skipped > 0;
                                    for j in 0..n {
                                        if all {
                                            off.remove(&(i, j));
                                        } else {
                                            off.insert((i, j));
                                        }
                                    }
                                }
                                ui.label(RichText::new(&p.path).strong());
                                ui.weak(format!("{n}"));
                            }
                            Some(j) => {
                                let h = &p.hits[j];
                                ui.add_space(20.0);
                                let mut on = !off.contains(&(i, j));
                                let name = format!("{} の{}行目", p.path, h.line + 1);
                                if ui.checkbox(&mut on, "").named(&name).changed() {
                                    if on {
                                        off.remove(&(i, j));
                                    } else {
                                        off.insert((i, j));
                                    }
                                }
                                ui.weak(format!("{}", h.line + 1));
                                let line = ui.add(
                                    egui::Button::new(line_job(ui, p, h, colors)).frame(false),
                                );
                                if line.on_hover_text("押すと、この行を開きます").clicked()
                                {
                                    *out = Some(Outcome::Open(p.path.clone(), h.line));
                                }
                            }
                        }
                    });
                }
            });
    }
}

/// 前後の文と、消える文字（取り消し線）・入る文字を1行にする
fn line_job(ui: &egui::Ui, plan: &NotePlan, hit: &Hit, colors: &Colors) -> LayoutJob {
    const AROUND: usize = 24;
    const MIDDLE: usize = 60;
    let (before, after) = plan.around(hit);
    // 字下げは見せない。長い行は、一致の近くだけを見せる
    let before = before.trim_start();
    let cut = before.char_indices().rev().nth(AROUND - 1);
    let before = match cut {
        Some((i, _)) if i > 0 => format!("…{}", &before[i..]),
        _ => before.to_string(),
    };
    let clip = |s: &str, max: usize| {
        let mut out: String = s.chars().take(max).collect();
        if out.len() < s.len() {
            out.push('…');
        }
        out.replace('\n', "⏎").replace('\r', "")
    };
    let v = ui.visuals();
    let size = ui.style().text_styles[&egui::TextStyle::Body].size;
    let fmt = |color, background| egui::TextFormat {
        font_id: egui::FontId::proportional(size),
        color,
        background,
        ..Default::default()
    };
    let weak = fmt(v.weak_text_color(), Color32::TRANSPARENT);
    let mut old = fmt(v.weak_text_color(), Color32::TRANSPARENT);
    old.strikethrough = egui::Stroke::new(1.0, v.error_fg_color);
    let mut job = LayoutJob::default();
    job.append(&before, 0.0, weak.clone());
    job.append(&clip(&plan.text[hit.range.clone()], MIDDLE), 0.0, old);
    job.append(
        &clip(&hit.with, MIDDLE),
        0.0,
        fmt(v.strong_text_color(), colors.find_bg),
    );
    job.append(&clip(after, 80), 0.0, weak);
    job
}
