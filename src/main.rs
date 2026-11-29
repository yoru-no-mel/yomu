#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod chrome;
mod config;
mod document;
mod fonts;
mod input;
#[cfg(target_os = "macos")]
mod macos_open;
mod pdf_view;
mod theme;

fn main() -> eframe::Result {
    #[cfg(target_os = "macos")]
    macos_open::register();

    let startup = std::env::args_os()
        .skip(1)
        .find(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(std::path::PathBuf::from);
    let storage = config::Config::path();
    let config = config::Config::load(storage.as_deref());
    let viewport = egui::ViewportBuilder::default()
        .with_title("yomu")
        .with_app_id("io.github.yoru-no-mel.yomu")
        .with_inner_size(config.window_size)
        .with_min_inner_size(chrome::frame::MIN_SIZE)
        .with_decorations(false);
    let icon = include_bytes!("../assets/icon.png");
    let viewport = if let Ok(icon) = eframe::icon_data::from_png_bytes(icon) {
        viewport.with_icon(icon)
    } else {
        viewport
    };
    eframe::run_native(
        "Yomu",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            macos_open::attach(&cc.egui_ctx);
            Ok(Box::new(app::App::new(
                &cc.egui_ctx,
                startup,
                config,
                storage,
            )))
        }),
    )
}
