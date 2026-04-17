use backup::BackupOptions;
use eframe::egui;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tracing::info;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::format;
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

    let subscriber = Registry::default().with(
        fmt::Layer::default()
            .with_ansi(true)
            .with_level(false)
            .with_writer(non_blocking),
    );
    tracing::subscriber::set_global_default(subscriber).expect("Unable to set global subscriber");

    guard
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SelectedMode {
    Backup,
    List,
    Diff,
    ListDiff,
    Search,
    MetaInfo,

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
    fuzzy_search_text: String,
    fuzzy_output: Arc<Mutex<Option<Vec<String>>>>,
    list_files_output: Arc<Mutex<Option<Vec<String>>>>,
}

impl eframe::App for MyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Backup GUI");
            ui.horizontal(|ui| {
                ui.set_width(ui.available_width());

                if ui.button("Backup").clicked() {
                    self.mode = SelectedMode::Backup;
                }
                if ui.button("Search").clicked() {
                    self.mode = SelectedMode::Search;
                }
                if ui.button("Meta Info").clicked() {
                    self.mode = SelectedMode::MetaInfo;
                }
                if ui.button("List").clicked() {
                    self.mode = SelectedMode::List;
                }
                if ui.button("Diff").clicked() {
                    self.mode = SelectedMode::Diff;
                }
            });

            // group with max height
            ui.group(|ui| {
                ui.set_max_height(400.);
                ui.set_width(ui.available_width());

                match self.mode {
                    SelectedMode::Backup => {
                        self.show_backup(ui);
                    }
                    SelectedMode::Search => {
                        self.show_search(ui);
                    }
                    SelectedMode::MetaInfo => {
                        self.show_meta_info(ui);
                    }
                    SelectedMode::List => {
                        self.show_list(ui);
                    }
                    SelectedMode::Diff => {
                        self.show_diff_backup(ui);
                    }
                    _ => {}
                }
            });
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_width(ui.available_width());

                // Display captured logs
                let log_output = self.log_output.lock().unwrap();
                let log_output_str = String::from_utf8(log_output.to_vec()).unwrap();
                ui.group(|ui| {
                    ui.set_max_height(400.);
                    ui.label("Log Console");
                    ui.label(log_output_str);
                });
            });
        });
    }
}

impl MyApp {
    fn new(log_output: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            log_output,
            ..Default::default()
        }
    }

    fn show_list(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label("Source Path:");
                ui.text_edit_singleline(&mut self.source);
            });
        });
        if ui.button("List Files").clicked() {
            info!("Listing files in {}", self.source);
            if let Ok(files) = backup::list_backups(Path::new(&self.source)) {
                let mut list_files_output = self.list_files_output.lock().unwrap();
                *list_files_output = Some(files.iter().map(|f| f.display().to_string()).collect());
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.group(|ui| {
                let list_files_output = self.list_files_output.lock().unwrap();
                if let Some(files) = list_files_output.as_ref() {
                    ui.label(format!("Files - {}", files.len()));
                    for file in files {
                        ui.horizontal(|ui| {
                            let text = file;
                            copy_button(ui, text);
                        });
                    }
                }
            });
        });
    }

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
                    let output = backup::do_backup(
                        &[&source],
                        Path::new(&destination),
                        &[],
                        &BackupOptions::default(),
                    )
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

    fn show_search(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label("Source Path:");
                ui.text_edit_singleline(&mut self.source);
                ui.label("File");
                ui.text_edit_singleline(&mut self.fuzzy_search_text);
            });
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            if ui.button("Run Search").clicked() {
                info!("Running search from {} to {}", self.source, self.output);
                {
                    {
                        // Clear the output
                        let mut fuzzy_output = self.fuzzy_output.lock().unwrap();
                        *fuzzy_output = None;
                    }
                    let fuzzy_output = self.fuzzy_output.clone();
                    let source = PathBuf::from_str(&self.source.clone()).expect("Infallible");
                    let find_text = self.fuzzy_search_text.clone();
                    std::thread::spawn(move || {
                        let output = backup::fuzzy_find(&source, Path::new(&find_text)).unwrap();
                        let mut fuzzy_output = fuzzy_output.lock().unwrap();
                        fuzzy_output.replace(output);
                    })
                };
            }
            if let Ok(out) = self.fuzzy_output.lock() {
                if let Some(paths) = out.as_deref() {
                    // let txt = paths.join("\n");
                    ui.group(|ui| {
                        ui.label("Fuzzy output");
                        for path in paths {
                            ui.horizontal(|ui| {
                                copy_button(ui, path);
                            });
                        }
                        // ui.label(&txt);
                    });
                }
            } else {
                ui.label("Search output");
            }
        });
    }

    fn show_meta_info(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label("Source Path:");
                ui.text_edit_singleline(&mut self.source);
            });
        });
        if ui.button("Show Meta Info").clicked() {
            info!("Show Meta info of {}", self.source);
            if let Ok(meta_info) = backup::MetaInfo::from_path(Path::new(&self.source)) {
                ui.label("Meta Info");
            }
        }
    }

    fn show_diff_backup(&mut self, ui: &mut egui::Ui) {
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

        if ui.button("Diff Backup").clicked() {
            info!("Diff backup from {}", self.source);
            {
                let source = self.source.clone();
                let destination = self.destination.clone();
                let backup_output = self.backup_output.clone();
                std::thread::spawn(move || {
                    if let Ok(files) = backup::do_diff_backup(
                        Path::new(&source),
                        Path::new(&destination),
                        &BackupOptions::default(),
                    ) {
                        *backup_output.lock().unwrap() = Some(files.display().to_string());
                    }
                })
            };
        }
        if let Some(output) = self.backup_output.lock().unwrap().as_ref() {
            ui.label(output);
        } else {
            ui.label("Diff output");
        }
    }
}

pub fn copy_button(ui: &mut egui::Ui, text: &str) -> bool {
    if ui.button(text).clicked() {
        // copy text to clipboard
        ui.output_mut(|o| text.clone_into(&mut o.copied_text));
        true
    } else {
        false
    }
}
