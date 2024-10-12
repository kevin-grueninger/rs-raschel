use eframe::egui;
use std::path::{Path, PathBuf};

pub mod backup;
mod diff;
mod error;
mod file;

fn main() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "raschel",
        options,
        Box::new(|_cc| Ok(Box::new(MyApp::default()))),
    )
}

#[derive(Default)]
struct MyApp {
    source: String,
    destination: String,
    output: String,
}

impl eframe::App for MyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Backup GUI");

            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Source Path:");
                    ui.text_edit_singleline(&mut self.source);
                });
                ui.horizontal(|ui| {
                    ui.label("Destination Path:");
                    ui.text_edit_singleline(&mut self.destination);
                });
            });

            if ui.button("Run Backup").clicked() {
                self.output = backup::do_backup(
                    &[Path::new(&self.source)],
                    Path::new(&self.destination),
                    &[],
                )
                .unwrap()
                .display()
                .to_string();
            }

            ui.label("Output:");
            ui.text_edit_multiline(&mut self.output);
        });
    }
}
