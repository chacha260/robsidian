//! Robsidian — Obsidian互換vaultのためのネイティブMarkdownノートアプリ。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod app;
mod base_view;
mod canvas_view;
mod commands;
mod config;
mod edit;
mod editor;
mod external;
mod find;
mod fold;
mod fonts;
mod graph;
mod highlight;
mod history_view;
mod hover;
mod instance;
mod math_view;
mod mermaid;
mod open;
mod panes;
mod player;
mod plugins;
mod preview;
mod profile;
mod props_ui;
mod recorder;
mod replace_view;
mod ribbon;
mod settings;
mod shortcuts;
mod sidebar;
mod theme;
mod unused_view;
mod updates;
mod url_scheme;
mod vim;
mod wheel;
mod workspace;

use eframe::egui;

fn main() -> eframe::Result {
    robsidian_core::proc::for_gui();
    // アンインストーラーから呼ばれる。このアプリが登録したリンクだけを外す
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--remove-links")
    {
        for scheme in robsidian_core::uri::SCHEMES {
            let _ = url_scheme::set(scheme, false);
        }
        return Ok(());
    }
    let start = app::Start::new(std::env::args_os().nth(1), config::Config::load());
    // もう開いていれば、その窓に任せて終わる
    if config::run_dir().is_some_and(|d| instance::send(&d, &start.request())) {
        return Ok(());
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title("Robsidian")
        // Linux で、.desktop のアイコンと窓を結び付ける名前
        .with_app_id("robsidian")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([640.0, 400.0]);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon-256.png"));
    let viewport = match icon {
        Ok(icon) => viewport.with_icon(icon),
        Err(_) => viewport,
    };
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "robsidian",
        options,
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc, start)))
        }),
    )
}
