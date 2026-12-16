#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;

fn main() -> eframe::Result {
    let initial = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title("RapidGit")
            .with_app_id("rapidgit")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(egui::IconData { rgba: rapidgit::icon::rgba(256), width: 256, height: 256 }),
        ..Default::default()
    };
    eframe::run_native(
        "RapidGit",
        options,
        Box::new(move |cc| Ok(Box::new(rapidgit::app::RapidGit::new(cc, initial)))),
    )
}
