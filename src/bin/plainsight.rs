#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use eframe::egui;
use monitor::{app::App, cleanup, history, sys, tray, update, watch};

fn main() -> eframe::Result {
    let args: Vec<String> =
        std::env::args_os().map(|a| a.to_string_lossy().into_owned()).skip(1).collect();
    let first = args.first().map(String::as_str);
    if first == Some(sys::HELPER) {
        sys::helper(&args[1..]);
        return Ok(());
    }
    if first == Some(cleanup::ADMIN) {
        cleanup::admin(&args[1..]);
        return Ok(());
    }
    if first == Some(update::PROBE) {
        println!("{}", update::VERSION);
        return Ok(());
    }
    #[cfg(windows)]
    if first.is_some_and(sys::run_service) {
        return Ok(());
    }
    if first == Some(tray::FLAG) {
        tray::run();
        return Ok(());
    }
    let shots = args.iter().position(|a| a == "--captures").and_then(|i| args.get(i + 1));
    let shots = shots.map(std::path::PathBuf::from);
    let dir = history::data_dir();
    let mut lock = watch::lock(&dir, watch::WINDOW);
    if first == Some(update::AFTER) {
        for _ in 0..75 {
            if lock.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            lock = watch::lock(&dir, watch::WINDOW);
        }
    }
    if shots.is_none() {
        if lock.is_none() {
            // The window is already open: bring it to the front.
            tray::open_window(&dir);
            return Ok(());
        }
        update::tidy();
        tray::ensure(&dir);
    }
    let icon = egui::IconData { rgba: tray::logo(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Plainsight")
            .with_app_id("plainsight")
            .with_icon(icon)
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([820.0, 580.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "plainsight",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, dir, shots)))),
    )
}
