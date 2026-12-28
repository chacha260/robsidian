//! 読み上げソフト（スクリーンリーダー）のための名前付け。
//! 記号だけのボタン・自分で描いたボタン・見出しの離れた入力欄は、そのままでは何なのかが伝わらない。

use eframe::egui::{
    accesskit::{self, Action},
    Event, EventFilter, Key, Modifiers, Rect, Response, Role, Sense, Ui, Vec2, WidgetInfo,
    WidgetText,
};

pub trait Named {
    /// 読み上げる名前を付ける（見た目は変わらない）
    fn named(self, name: &str) -> Self;
    /// 自分で描いたものを、`name` という名前のボタンとして伝える
    fn button_named(self, name: &str) -> Self;
    /// マウスを乗せたときの説明を、読み上げる名前にもする
    fn tip(self, text: impl Into<WidgetText>) -> Self;
}

impl Named for Response {
    fn named(self, name: &str) -> Self {
        // 名前を作り直すのは、読み上げソフトが動いているときだけ
        self.ctx
            .accesskit_node_builder(self.id, |node| node.set_label(name));
        self
    }

    fn button_named(self, name: &str) -> Self {
        self.widget_info(|| WidgetInfo::labeled(Role::Button, self.enabled(), name));
        self
    }

    fn tip(self, text: impl Into<WidgetText>) -> Self {
        let text = text.into();
        self.named(text.text()).on_hover_text(text)
    }
}

/// `Drawn::show` で、使う人がしたこと
#[derive(Default)]
pub struct Picked {
    /// いま選ばれている（キーの相手になっている）もの
    pub focused: Option<usize>,
    /// 矢印キーなどで、ここへ移った
    pub moved: Option<usize>,
    /// Enter・スペース・読み上げソフトの操作で押された
    pub pressed: Option<usize>,
}

/// 1枚の絵として描いた図の中身を、キーと読み上げソフトで1つずつたどれるようにするもの。
/// 矢印キー（ほかの欄に何も入力していないとき）か Tab で図に入ると `start` に止まり、
/// 矢印・Home・End で移る（Tab を押すと図から出る）
pub struct Drawn<'a> {
    /// 図全体の欄
    pub area: &'a Response,
    /// 図の名前
    pub name: &'a str,
    pub count: usize,
    /// 図に入ったときに止まるもの
    pub start: usize,
    /// `start` を選んだ状態にする
    pub take_focus: bool,
}

impl Drawn<'_> {
    /// `key` は中身を見分ける文字列、`about` は選ばれているものの詳しい説明
    pub fn show<'k>(
        self,
        ui: &Ui,
        key: impl Fn(usize) -> &'k str,
        rect: impl Fn(usize) -> Rect,
        name: impl Fn(usize) -> String,
        about: impl Fn(usize) -> String,
    ) -> Picked {
        let ctx = ui.ctx();
        // 読み上げソフトが動いているときだけ、全部のものを伝える
        let reader = ctx
            .accesskit_node_builder(self.area.id, |node| {
                node.set_role(Role::Group);
                node.set_label(self.name);
            })
            .is_some();
        let mut picked = Picked::default();
        if self.count == 0 || !self.area.enabled() {
            return picked;
        }
        let id = |i: usize| self.area.id.with(key(i));
        const ARROWS: [Key; 4] = [
            Key::ArrowDown,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowLeft,
        ];
        let entered = ctx.memory(|m| m.focused().is_none())
            && ui.input_mut(|i| ARROWS.iter().any(|&k| i.consume_key(Modifiers::NONE, k)));
        if self.take_focus || entered {
            ctx.memory_mut(|m| m.request_focus(id(self.start)));
        }
        let focused = ctx.memory(|m| m.focused());
        picked.focused = focused.and_then(|f| (0..self.count).find(|&i| id(i) == f));
        if let Some(i) = picked.focused {
            let last = self.count - 1;
            let (to, press) = ui.input_mut(|input| {
                let mut hit = |key| input.consume_key(Modifiers::NONE, key);
                let to = if hit(Key::ArrowDown) || hit(Key::ArrowRight) {
                    Some((i + 1).min(last))
                } else if hit(Key::ArrowUp) || hit(Key::ArrowLeft) {
                    Some(i.saturating_sub(1))
                } else if hit(Key::Home) {
                    Some(0)
                } else if hit(Key::End) {
                    Some(last)
                } else {
                    None
                };
                (to, hit(Key::Enter) || hit(Key::Space))
            });
            picked.pressed = press.then_some(i);
            picked.moved = to.filter(|&to| to != i);
        }
        // 読み上げソフトからの操作。egui が受け取るのは、Tab で止まれるものの分だけ
        let asked = ui.input(|input| {
            input.events.iter().find_map(|e| match e {
                Event::AccessKitActionRequest(r)
                    if matches!(r.action, Action::Click | Action::Focus) =>
                {
                    Some((r.target_node, r.action))
                }
                _ => None,
            })
        });
        if let Some((node, action)) = asked {
            if let Some(i) = (0..self.count).find(|&i| id(i).accesskit_id() == node) {
                if action == Action::Click {
                    picked.pressed = Some(i);
                } else {
                    picked.moved = Some(i);
                }
            }
        }
        if let Some(i) = picked.moved {
            ctx.memory_mut(|m| m.request_focus(id(i)));
            picked.focused = Some(i);
        }

        let stop = picked.focused.unwrap_or(self.start.min(self.count - 1));
        let all = if reader {
            0..self.count
        } else {
            stop..stop + 1
        };
        for i in all {
            let sense = if i == stop {
                Sense::focusable_noninteractive()
            } else {
                Sense::empty()
            };
            let r = rect(i).intersect(self.area.rect);
            // 図の外にあるものは、大きさの無い場所にする
            let r = if r.is_negative() {
                Rect::from_min_size(self.area.rect.clamp(r.min), Vec2::ZERO)
            } else {
                r
            };
            ui.interact(r, id(i), sense);
            ctx.accesskit_node_builder(id(i), |node| {
                node.set_role(Role::Button);
                node.set_label(name(i));
                let (min, max) = (r.min, r.max);
                node.set_bounds(accesskit::Rect {
                    x0: min.x.into(),
                    y0: min.y.into(),
                    x1: max.x.into(),
                    y1: max.y.into(),
                });
                node.add_action(Action::Click);
                node.add_action(Action::Focus);
                if i == stop {
                    node.set_description(about(i));
                }
            });
        }
        let arrows = EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            ..Default::default()
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(id(stop), arrows));
        picked
    }
}

/// 長い文章を、読み上げる名前として短くする
pub fn brief(text: &str) -> String {
    const MAX: usize = 120;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}
