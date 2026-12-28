#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod runtime;
mod ui;
mod video_view;

use runtime::AppController;
use ui::SincroApp;

fn main() -> eframe::Result<()> {
    let ctrl = match AppController::init() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Erro ao inicializar Sincro: {e}");
            std::process::exit(1);
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sincro — Compartilhamento Privado")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([760.0, 500.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "Sincro",
        options,
        Box::new(move |cc| Ok(Box::new(SincroApp::new(cc, ctrl)))),
    )
}
