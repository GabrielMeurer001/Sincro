#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod diagnostics;
mod links;
mod runtime;
mod style;
mod ui;
mod update;
mod video_view;

use runtime::AppController;
use ui::SincroApp;

fn main() -> eframe::Result<()> {
    let Some(_instance) = links::launch().map_err(|e| eframe::Error::AppCreation(Box::new(e)))?
    else {
        return Ok(());
    };
    if eframe::wgpu::Backends::from_env().is_none() {
        match run(true) {
            Err(eframe::Error::Wgpu(err)) => eprintln!("OpenGL indisponível: {err}"),
            result => return result,
        }
    }
    run(false)
}

fn run(prefer_gl: bool) -> eframe::Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/eclipse.png"))
        .map_err(|err| eframe::Error::AppCreation(Box::new(err)))?;
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_decorations(false)
            .with_title("Sincro — Compartilhamento Privado")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([760.0, 500.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    if prefer_gl
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
    {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }

    eframe::run_native(
        "Sincro",
        options,
        Box::new(|cc| Ok(Box::new(SincroApp::new(cc, AppController::init()?)))),
    )
}
