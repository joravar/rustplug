#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio_out;
mod bundled;
mod editor;
mod file_io;
mod gpx;
mod history;
mod theme;
mod ui;
mod units;
mod worker;

use app::RustPlugApp;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 620.0])
            .with_title("RustPlug — RT-950 Pro Console & Firmware Studio"),
        ..Default::default()
    };
    eframe::run_native(
        "RustPlug",
        options,
        Box::new(|cc| Ok(Box::new(RustPlugApp::new(cc)))),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;

    let web_options = eframe::WebOptions::default();
    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window()
            .expect("no window")
            .document()
            .expect("no document");
        let canvas = document
            .get_element_by_id("rustplug_canvas")
            .expect("missing #rustplug_canvas")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#rustplug_canvas is not a canvas");

        let start_result = eframe::WebRunner::new()
            .start(
                canvas,
                web_options,
                Box::new(|cc| Ok(Box::new(RustPlugApp::new(cc)))),
            )
            .await;

        if let Err(err) = start_result {
            web_sys::console::error_1(&err);
        }
    });
}
