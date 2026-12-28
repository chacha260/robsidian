//! 左サイドバーの部品: 月のカレンダーと、タグの木。

use crate::access::Named as _;
use crate::editor::Colors;
use chrono::{Datelike, Duration, Local, NaiveDate};
use eframe::egui::{self, Color32, RichText};
use std::collections::{BTreeMap, BTreeSet};

/// カレンダーの日に付ける印
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mark {
    /// デイリーノートがある
    pub note: bool,
    /// 期日の、終わっていないタスクの数
    pub tasks: usize,
}

/// 月のカレンダー（`month` はその月の1日）。日をクリックしたら返す
pub fn calendar(
    ui: &mut egui::Ui,
    month: &mut NaiveDate,
    selected: Option<NaiveDate>,
    colors: &Colors,
    mark: impl Fn(NaiveDate) -> Mark,
) -> Option<NaiveDate> {
    let mut out = None;
    ui.horizontal(|ui| {
        if ui.small_button("<").tip("前の月").clicked() {
            *month = month
                .checked_sub_months(chrono::Months::new(1))
                .unwrap_or(*month);
        }
        ui.label(RichText::new(format!("{}年{}月", month.year(), month.month())).strong());
        if ui.small_button(">").tip("次の月").clicked() {
            *month = month
                .checked_add_months(chrono::Months::new(1))
                .unwrap_or(*month);
        }
    });
    let today = Local::now().date_naive();
    egui::Grid::new("calendar")
        .spacing([2.0, 2.0])
        .min_col_width(26.0)
        .show(ui, |ui| {
            // サイドバーは長い文字を省略する設定なので、2桁の日が「…」にならないようにする
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.spacing_mut().button_padding.x = 0.0;
            for (i, w) in ["日", "月", "火", "水", "木", "金", "土"]
                .iter()
                .enumerate()
            {
                let c = match i {
                    0 => Color32::from_rgb(0xe0, 0x60, 0x60),
                    6 => Color32::from_rgb(0x60, 0x90, 0xe0),
                    _ => colors.dim,
                };
                ui.label(RichText::new(*w).small().color(c));
            }
            ui.end_row();
            // その月の1日の曜日まで空ける
            let lead = month.weekday().num_days_from_sunday() as usize;
            for _ in 0..lead {
                ui.label("");
            }
            let mut day = *month;
            let mut col = lead;
            while day.month() == month.month() {
                let text = RichText::new(day.day().to_string());
                let text = if day == today {
                    text.strong().underline()
                } else {
                    text
                };
                let mut cell = ui.add_sized(
                    [26.0, 22.0],
                    egui::Button::selectable(selected == Some(day), text),
                );
                let m = mark(day);
                if m != Mark::default() {
                    let mut dots = Vec::new();
                    let mut tip = Vec::new();
                    if m.note {
                        dots.push(colors.accent);
                        tip.push("デイリーノートあり".to_string());
                    }
                    if m.tasks > 0 {
                        dots.push(Color32::from_rgb(0xe0, 0x90, 0x40));
                        tip.push(format!("期日のタスク {}件", m.tasks));
                    }
                    let y = cell.rect.bottom() - 2.5;
                    let left = cell.rect.center().x - (dots.len() - 1) as f32 * 3.0;
                    for (i, color) in dots.into_iter().enumerate() {
                        let at = egui::pos2(left + i as f32 * 6.0, y);
                        ui.painter().circle_filled(at, 1.8, color);
                    }
                    cell = cell.on_hover_text(tip.join("\n"));
                }
                if cell.clicked() {
                    out = Some(day);
                }
                col += 1;
                if col.is_multiple_of(7) {
                    ui.end_row();
                }
                day += Duration::days(1);
            }
        });
    out
}

/// タグの木の1つの節
#[derive(Debug, Default)]
pub struct TagNode {
    /// 見せる名前（`親/子` の最後の部分）
    pub name: String,
    /// `#` を除いたタグの全体
    pub tag: String,
    /// このタグか子タグを持つノートの数
    pub count: usize,
    pub children: Vec<TagNode>,
}

/// タグを `/` で分けて木にする。大文字と小文字の違いはまとめる（最初に出たものを見せる）
pub fn tag_tree(tags: &BTreeMap<&str, Vec<&str>>) -> Vec<TagNode> {
    #[derive(Default)]
    struct Build<'a> {
        name: &'a str,
        tag: &'a str,
        notes: BTreeSet<&'a str>,
        children: BTreeMap<String, Build<'a>>,
    }
    fn finish(children: BTreeMap<String, Build>) -> Vec<TagNode> {
        let node = |b: Build| TagNode {
            name: b.name.to_string(),
            tag: b.tag.to_string(),
            count: b.notes.len(),
            children: finish(b.children),
        };
        children.into_values().map(node).collect()
    }
    let mut root = Build::default();
    for (&tag, notes) in tags {
        let mut at = &mut root;
        let mut end = 0;
        for part in tag.split('/') {
            end += part.len();
            at = at.children.entry(part.to_lowercase()).or_default();
            if at.tag.is_empty() {
                at.name = part;
                at.tag = &tag[..end];
            }
            at.notes.extend(notes);
            end += 1;
        }
    }
    finish(root.children)
}

/// タグの木で起きたこと
pub enum TagEvent {
    /// そのタグで検索する
    Search(String),
    Rename(String),
}

pub fn tag_tree_ui(ui: &mut egui::Ui, nodes: &[TagNode], event: &mut Option<TagEvent>) {
    let row = |ui: &mut egui::Ui, node: &TagNode, event: &mut Option<TagEvent>| {
        let r = ui.selectable_label(false, format!("#{}  ({})", node.name, node.count));
        if r.clicked() {
            *event = Some(TagEvent::Search(node.tag.clone()));
        }
        r.context_menu(|ui| {
            if ui.button("改名…").clicked() {
                *event = Some(TagEvent::Rename(node.tag.clone()));
            }
        });
    };
    for node in nodes {
        if node.children.is_empty() {
            row(ui, node, event);
            continue;
        }
        let id = ui.make_persistent_id(("tag", &node.tag));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
            .show_header(ui, |ui| row(ui, node, event))
            .body(|ui| tag_tree_ui(ui, &node.children, event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_make_a_tree() {
        let tags = BTreeMap::from([
            ("Work/a", vec!["1.md", "2.md"]),
            ("work", vec!["1.md"]),
            ("work/b/c", vec!["3.md"]),
            ("x", vec!["1.md"]),
        ]);
        fn show(nodes: &[TagNode]) -> String {
            let one = |n: &TagNode| format!("{}:{}[{}]", n.tag, n.count, show(&n.children));
            nodes.iter().map(one).collect::<Vec<_>>().join(" ")
        }
        // 親の件数は、子タグのノートも重なりなしで数える
        assert_eq!(
            show(&tag_tree(&tags)),
            "Work:3[Work/a:2[] work/b:1[work/b/c:1[]]] x:1[]"
        );
    }
}
