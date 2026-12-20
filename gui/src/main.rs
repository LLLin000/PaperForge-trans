#![forbid(unsafe_code)]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod engine;
mod icons;
mod model;
mod settings;
mod theme;

use rune::AppSpec;

#[cfg(target_os = "windows")]
const FAMILIES: (&str, &str) = ("Microsoft YaHei UI, Segoe UI", "Cascadia Mono, Consolas");
#[cfg(target_os = "macos")]
const FAMILIES: (&str, &str) = ("PingFang SC, SF Pro Text", "SF Mono, Menlo");
#[cfg(all(unix, not(target_os = "macos")))]
const FAMILIES: (&str, &str) = ("Noto Sans CJK SC, Inter", "DejaVu Sans Mono");

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--version") {
        println!("paperforge-trans-gui {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let mut settings = settings::AppSettings::load();
    settings.apply_host_args(&mut args);
    let state = app::State::new(settings);
    let spec = AppSpec::<app::State> {
        min_size: Some((980.0, 660.0)),
        families: FAMILIES,
        scenes: app::scenes(),
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        ..AppSpec::new("PaperForge-trans", (1280.0, 820.0), app::init, app::view)
    };
    rune::App::new(spec)
        .args(args)
        .init(move || state)
        .run();
}
