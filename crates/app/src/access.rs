//! 読み上げソフト（スクリーンリーダー）のための名前付け。
//! 記号だけのボタン・自分で描いたボタン・見出しの離れた入力欄は、そのままでは何なのかが伝わらない。

use eframe::egui::{Response, Role, WidgetInfo, WidgetText};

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
