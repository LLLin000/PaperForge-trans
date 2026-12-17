mod app;
mod model;
mod runner;
mod settings;
mod ui;

fn main() -> eframe::Result {
    let mut settings = settings::AppSettings::load();
    settings.apply_args(std::env::args().skip(1));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("PaperForge-trans")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([1180.0, 780.0]),
        ..Default::default()
    };
    eframe::run_native(
        "PaperForge-trans",
        options,
        Box::new(move |cc| {
            ui::theme::install_fonts(&cc.egui_ctx);
            Ok(Box::new(app::TransApp::new(settings)))
        }),
    )
}
