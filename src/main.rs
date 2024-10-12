use std::path::Path;

use backup::FileChange;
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
#[derive(Debug, Args)]
struct BackupArgs {
    #[clap(short, long)]
    source: Vec<String>,
    #[clap(short, long)]
    destination: String,
    #[clap(short, long)]
    exclude_paths: Option<Vec<String>>,
}

#[derive(Debug, Args)]
struct DiffArgs {
    #[clap(short, long)]
    source: String,
    #[clap(short, long)]
    destination: String,
}

fn main() {
    let app = App::parse();
    match app.commands {
        Commands::Backup(BackupArgs {
            source,
            destination,
            exclude_paths,
        }) => {
            let source: Vec<_> = source.iter().map(Path::new).collect();
            let destination = Path::new(&destination);
            let exclude_paths: Vec<&Path> = exclude_paths
                .as_ref()
                .map(|paths| paths.iter().map(Path::new).collect::<Vec<_>>())
                .unwrap_or_default();
            backup::do_backup(&source, destination, &exclude_paths).unwrap();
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
            let diff = backup::do_diff_backup(source, destination).unwrap();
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
                println!("{}", String::from_utf8_lossy(&change.unwrap_or_default()));
            }
        }
    }
    //     backup::do_backup(&[Path::new("./")], Path::new("./"), &[]).unwrap();
}
