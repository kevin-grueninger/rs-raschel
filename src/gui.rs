use eframe::egui;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tracing::info;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{fmt, layer::SubscriberExt, Registry};

pub mod backup;
mod diff;
mod error;
mod file;

fn main() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions::default();

    // Create a shared vector to capture logs
    let log_output = Arc::new(Mutex::new(Vec::new()));

    // Set up tracing subscriber
    let _guard = setup_tracing(log_output.clone());

    eframe::run_native(
        "Backup GUI",
        options,
        Box::new(|_cc| Ok(Box::new(MyApp::new(log_output.clone())))),
    )
}

struct LogWriter {
    log_output: Arc<Mutex<Vec<u8>>>,
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log_output.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.log_output.lock().unwrap().flush()
    }
}

fn setup_tracing(log_output: Arc<Mutex<Vec<u8>>>) -> WorkerGuard {
    //async writer
    let writer = LogWriter { log_output };

    let (non_blocking, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .buffered_lines_limit(100_000)
        .finish(writer);

    let subscriber = Registry::default().with(fmt::Layer::default().with_writer(non_blocking));

    tracing::subscriber::set_global_default(subscriber).expect("Unable to set global subscriber");

    guard
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SelectedMode {
    Backup,
    List,
    Diff,
    ListDiff,
    #[default]
    None,
}

#[derive(Default)]
struct MyApp {
    log_output: Arc<Mutex<Vec<u8>>>,
    source: String,
    destination: String,
    output: String,
    mode: SelectedMode,
    backup_output: Arc<Mutex<Option<String>>>,
}

impl MyApp {
    fn new(log_output: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            log_output,
            ..Default::default()
        }
    }
}

impl eframe::App for MyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Backup GUI");

            if ui.button("Backup").clicked() {
                self.mode = SelectedMode::Backup;
            }
            match self.mode {
                SelectedMode::Backup => {
                    self.show_backup(ui);
                }
                SelectedMode::List => {}
                _ => {}
            }

            // Display captured logs
            let log_output = self.log_output.lock().unwrap();
            let log_output_str = String::from_utf8(log_output.to_vec()).unwrap();
            ui.group(|ui| {
                ui.label("Log Console");
                ui.label(log_output_str);
            });
        });
    }
}

impl MyApp {
    fn show_backup(&mut self, ui: &mut egui::Ui) {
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
            info!(
                "Running backup from {} to {}",
                self.source, self.destination
            );
            {
                let backup_output = self.backup_output.clone();
                let source = PathBuf::from_str(&self.source.clone()).expect("Infallible");
                let destination = PathBuf::from_str(&self.destination.clone()).expect("Infallible");
                std::thread::spawn(move || {
                    let output = backup::do_backup(&[&source], Path::new(&destination), &[])
                        .unwrap()
                        .display()
                        .to_string();
                    let mut backup_output = backup_output.lock().unwrap();
                    *backup_output = Some(output);
                })
            };
        }
        if let Ok(out) = self.backup_output.lock() {
            ui.label(out.as_deref().unwrap_or_default());
        } else {
            ui.label("Backup output");
        }
    }
}
