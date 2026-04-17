use std::path::{Path, PathBuf};

use backup::{FileChange, FileChangeData};
use clap::{Args, Parser, Subcommand};

pub mod backup;
mod diff;
mod error;
mod file;

#[derive(Debug, Parser)]
#[command(version, about, long_about=None)]
struct App {
    #[clap(subcommand)]
    commands: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[clap(about = "Backup files")]
    #[command(about)]
    Backup(BackupArgs),
    #[clap(about = "List backups")]
    #[command(about)]
    List { source: String },
    #[clap(about = "Diff backups")]
    #[command(about)]
    Diff(DiffArgs),
    #[command(about)]
    ListDiff { source: String },
}

#[derive(Debug, Args, Clone)]
struct BackupArgOptions {
    #[clap(long, default_value_t = 9)]
    compression_level: i64,
    #[clap(long)]
    from: Option<String>,
    #[clap(long)]
    to: Option<String>,
    #[clap(subcommand)]
    variant: BackupArgVariant,
}

#[derive(Debug, Subcommand, Clone)]
enum BackupArgVariant {
    #[clap(about = "Full backup")]
    Full,
    #[clap(about = "Diff backup")]
    Diff,
}

#[derive(Debug, Args)]
struct BackupArgs {
    #[clap(short, long)]
    source: Vec<String>,
    #[clap(short, long)]
    destination: String,
    #[clap(short, long)]
    exclude_paths: Option<Vec<String>>,
    #[clap(flatten)]
    options: BackupArgOptions,
}

#[derive(Debug, Args)]
struct DiffArgs {
    #[clap(short, long)]
    source: String,
    #[clap(short, long)]
    destination: String,
}

mod convert {
    use std::path::PathBuf;

    use crate::{backup, BackupArgVariant};

    pub const fn variant(var: &BackupArgVariant) -> backup::BackupVariant {
        match var {
            BackupArgVariant::Full => backup::BackupVariant::Full,
            BackupArgVariant::Diff => backup::BackupVariant::Diff,
        }
    }

    pub fn options(options: crate::BackupArgOptions) -> backup::BackupOptions {
        backup::BackupOptions::new(
            options.compression_level,
            options.from.map(PathBuf::from),
            options.to.map(PathBuf::from),
            variant(&options.variant),
        )
    }
}

fn main() {
    let app = App::parse();
    match app.commands {
        Commands::Backup(BackupArgs {
            source,
            destination,
            exclude_paths,
            options,
        }) => {
            let source: Vec<_> = source.iter().map(Path::new).collect();
            let destination = Path::new(&destination);
            let exclude_paths: Vec<&Path> = exclude_paths
                .as_ref()
                .map(|paths| paths.iter().map(Path::new).collect::<Vec<_>>())
                .unwrap_or_default();

            match options.variant {
                BackupArgVariant::Full => {
                    backup::do_backup(
                        &source,
                        destination,
                        &exclude_paths,
                        &convert::options(options),
                    )
                    .unwrap();
                }
                BackupArgVariant::Diff => {
                    let options = convert::options(options);
                    let from = options
                        .from()
                        .expect("From path is required for diff backup");
                    let to = options.to().expect("To path is required for diff backup");
                    backup::do_diff_backup(from, to, &options).unwrap();
                }
            }
        }
        Commands::List { source } => {
            let backups = backup::list_backups(Path::new(&source)).unwrap();
            println!("Backups in {source}");
            for backup in backups {
                println!("{}", backup.display());
            }
        }
        Commands::Diff(DiffArgs {
            source,
            destination,
        }) => {
            let source = Path::new(&source);
            let destination = Path::new(&destination);
            let diff =
                backup::do_diff_backup(source, destination, &backup::BackupOptions::default())
                    .unwrap();
            println!("{}", diff.display());
        }
        Commands::ListDiff { source } => {
            let source = source.replace('\\', "/");
            let diffs = backup::get_diffs(Path::new(&source)).unwrap();
            println!("Diffs in {source}");
            for FileChange {
                r#type,
                file_obj,
                change,
            } in diffs
            {
                println!("{type}: {}", file_obj.filename.display());
                if let Some(change) = change {
                    match change {
                        FileChangeData::Binary => println!("Binary file"),
                        FileChangeData::Text(text) => println!("{text}"),
                    }
                } else {
                    println!("No change");
                }
            }
        }
    }
    //     backup::do_backup(&[Path::new("./")], Path::new("./"), &[]).unwrap();
    let storage_path = PathBuf::from("backup_storage.json");
    backup::BACKUP_STORAGE
        .get()
        .expect("Failed to get backup storage")
        .lock()
        .unwrap()
        .save_to_file(&storage_path)
        .expect("Failed to save backup storage to file");
}

#[cfg(test)]
mod tests {
    use crate::{backup, convert, BackupArgOptions, BackupArgVariant};

    #[test]
    fn test_convert_variant_to_diff() {
        let variant = convert::variant(&BackupArgVariant::Diff);
        assert!(matches!(variant, backup::BackupVariant::Diff));
    }

    #[test]
    fn test_convert_options_keeps_values() {
        let options = BackupArgOptions {
            compression_level: 5,
            from: Some("from.zip".to_string()),
            to: Some("to-dir".to_string()),
            variant: BackupArgVariant::Full,
        };

        let converted = convert::options(options);

        assert_eq!(converted.compression_level(), 5);
        assert_eq!(
            converted.from().map(|p| p.to_string_lossy().to_string()),
            Some("from.zip".to_string())
        );
        assert_eq!(
            converted.to().map(|p| p.to_string_lossy().to_string()),
            Some("to-dir".to_string())
        );
        assert!(matches!(converted.variant(), backup::BackupVariant::Full));
    }
}
