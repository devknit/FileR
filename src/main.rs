#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod commands;
mod folder_stats;
mod fsutil;
mod i18n;
mod icons;
mod inspector;
mod layout;
mod ops;
mod palette;
mod platform;
mod settings;
mod shell;
mod tab;
mod textload;
mod theme;
mod ui_chrome;
mod ui_panel;
mod ui_popups;
mod widgets;

use std::path::PathBuf;

fn main() -> eframe::Result {
    platform::init_process();

    let opts = settings::Options::load();
    let state = settings::State::load();
    i18n::init(settings::config_dir().map(|d| d.join("locales")));
    i18n::set_language(&opts.language);

    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FileR")
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([520.0, 320.0])
            .with_decorations(false)
            .with_resizable(true)
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "FileR",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, opts, state, start)))),
    )
}
