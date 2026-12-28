//! 使っていない添付ファイルの整理。一覧から選んだものをゴミ箱へ移す（自動では消さない）。

use crate::access::Named as _;
use crate::preview;
use eframe::egui::{self, RichText, ScrollArea};
use robsidian_core::unused::{size_label, Unused};
use robsidian_core::Vault;
use std::collections::BTreeSet;

pub struct UnusedView {
    files: Vec<Unused>,
    selected: BTreeSet<String>,
}

pub enum Outcome {
    Close,
    /// 既定のアプリで中を見る
    Open(String),
    /// 選んだものをゴミ箱へ
    Delete(Vec<String>),
}

impl UnusedView {
    pub fn new(files: Vec<Unused>) -> Self {
        Self {
            files,
            selected: BTreeSet::new(),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, vault: &Vault) -> Option<Outcome> {
        let mut out = None;
        let modal = egui::Modal::new(egui::Id::unique("unused-files")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading("使っていない添付ファイル");
            ui.add_space(4.0);
            ui.weak("名前を押すと、既定のアプリで開きます。画像は、指すと中が見えます。");
            ui.add_space(6.0);
            if self.files.is_empty() {
                ui.label("使っていない添付ファイルはありません");
            }
            let height = (ctx.content_rect().height() - 260.0).max(120.0);
            ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (mentioned, title, note) in [
                    (false, "どこにも出てこない", ""),
                    (
                        true,
                        "使っているかもしれない",
                        "リンクや埋め込みではないが、名前がどこかに書かれています",
                    ),
                ] {
                    let files: Vec<&Unused> = self
                        .files
                        .iter()
                        .filter(|f| f.mentioned == mentioned)
                        .collect();
                    if files.is_empty() {
                        continue;
                    }
                    let total: u64 = files.iter().map(|f| f.size).sum();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.strong(format!(
                            "{title}（{}件、{}）",
                            files.len(),
                            size_label(total)
                        ));
                        let all = files.iter().all(|f| self.selected.contains(&f.path));
                        let name = if all {
                            "選択を外す"
                        } else {
                            "すべて選ぶ"
                        };
                        if ui.small_button(name).clicked() {
                            for f in &files {
                                if all {
                                    self.selected.remove(&f.path);
                                } else {
                                    self.selected.insert(f.path.clone());
                                }
                            }
                        }
                    });
                    if !note.is_empty() {
                        ui.weak(note);
                    }
                    for f in files {
                        ui.horizontal(|ui| {
                            let mut on = self.selected.contains(&f.path);
                            if ui.checkbox(&mut on, "").named(&f.path).changed() {
                                if on {
                                    self.selected.insert(f.path.clone());
                                } else {
                                    self.selected.remove(&f.path);
                                }
                            }
                            ui.label(RichText::new(size_label(f.size)).monospace().weak());
                            let mut name = ui.selectable_label(false, &f.path);
                            if preview::is_image(&f.path) {
                                name = name.on_hover_ui(|ui| {
                                    let uri = preview::file_uri(vault, &f.path);
                                    ui.add(
                                        egui::Image::new(uri)
                                            .max_size(egui::vec2(320.0, 320.0))
                                            .fit_to_original_size(1.0),
                                    );
                                });
                            }
                            if name.clicked() {
                                out = Some(Outcome::Open(f.path.clone()));
                            }
                        });
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let picked: u64 = self
                    .files
                    .iter()
                    .filter(|f| self.selected.contains(&f.path))
                    .map(|f| f.size)
                    .sum();
                let n = self.selected.len();
                let label = format!("選んだ{n}件をゴミ箱へ移動（{}）", size_label(picked));
                if ui.add_enabled(n > 0, egui::Button::new(label)).clicked() {
                    out = Some(Outcome::Delete(self.selected.iter().cloned().collect()));
                }
                if ui.button("閉じる").clicked() {
                    out = Some(Outcome::Close);
                }
            });
        });
        if modal.should_close() {
            out = Some(Outcome::Close);
        }
        out
    }
}
