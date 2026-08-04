mod app;
mod keymap;
mod panels;
mod state;
mod syntax;
mod tabs;
mod ui;
mod user;
mod workers;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([700.0, 420.0])
            .with_title("text-editor")
            // The launcher's icon and the window's are one file, so the task
            // switcher shows what the desktop entry showed.
            .with_icon(ui::icon::app_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "text-editor",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
