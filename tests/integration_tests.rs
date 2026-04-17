use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rs_raschel::{
    backup::{
        self, BackupOptions, BackupVariant, FileChangeData, FileChangeType, MetaInfo,
    },
    file,
};
use tempfile::TempDir;
use zip::ZipArchive;

fn make_fixture_tree(source: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let root_text = source.join("root.txt");
    let nested_text = source.join("nested").join("note.txt");
    let changed_binary = source.join("binary").join("payload.bin");
    let deleted_text = source.join("delete-me.txt");

    fs::create_dir_all(nested_text.parent().unwrap()).unwrap();
    fs::create_dir_all(changed_binary.parent().unwrap()).unwrap();

    fs::write(&root_text, "root content").unwrap();
    fs::write(&nested_text, "nested content").unwrap();
    fs::write(&changed_binary, [0_u8, 159, 146, 150]).unwrap();
    fs::write(&deleted_text, "delete this file").unwrap();

    (root_text, nested_text, changed_binary, deleted_text)
}

fn normalized_archive_entry(path: &Path) -> String {
    file::to_archive_path(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

fn find_archive_entry_by_filename(archive: &ZipArchive<File>, path: &Path) -> String {
    let filename = path
        .file_name()
        .expect("path should have filename")
        .to_string_lossy();
    archive
        .file_names()
        .find(|name| name.ends_with(filename.as_ref()))
        .unwrap_or_else(|| panic!("archive entry not found for '{filename}'"))
        .to_string()
}

fn force_newer_mtime(path: &Path) {
    let now = i64::try_from(
        SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before unix epoch")
        .as_secs(),
    )
    .expect("unix timestamp did not fit into i64");
    filetime::set_file_mtime(path, filetime::FileTime::from_unix_time(now + 5, 0)).unwrap();
}

#[test]
fn full_backup_creates_zip_with_meta_and_nested_entries() {
    let temp_dir = TempDir::new().unwrap();
    let source = temp_dir.path().join("source");
    let destination = temp_dir.path().join("backups");

    fs::create_dir_all(&source).unwrap();
    let (root_text, nested_text, binary_file, _deleted_text) = make_fixture_tree(&source);

    let backup_path = backup::do_backup(&[source.as_path()], &destination, &[], &BackupOptions::default())
        .unwrap();

    assert!(backup_path.exists());
    assert!(backup_path.file_name().unwrap().to_string_lossy().ends_with(".zip"));

    let meta_info = MetaInfo::from_path(&backup_path).unwrap();
    assert!(!meta_info.diff_backup());
    assert!(!meta_info.dirs().is_empty());

    let listed_files = backup::list_backups(&backup_path).unwrap();
    assert!(listed_files.contains(&root_text));
    assert!(listed_files.contains(&nested_text));
    assert!(listed_files.contains(&binary_file));

    let mut archive = ZipArchive::new(File::open(&backup_path).unwrap()).unwrap();
    assert!(archive.by_name("meta.info").is_ok());

    let nested_entry = normalized_archive_entry(&nested_text);
    let mut nested_content = String::new();
    {
        let mut nested_archive_file = archive.by_name(&nested_entry).unwrap();
        nested_archive_file
            .read_to_string(&mut nested_content)
            .unwrap();
    }
    assert_eq!(nested_content, "nested content");

    let binary_entry = normalized_archive_entry(&binary_file);
    let mut binary_contents = Vec::new();
    {
        let mut binary_archive_file = archive.by_name(&binary_entry).unwrap();
        binary_archive_file.read_to_end(&mut binary_contents).unwrap();
    }
    assert_eq!(binary_contents, vec![0_u8, 159, 146, 150]);
}

#[test]
fn diff_backup_captures_text_binary_and_deleted_changes() {
    let temp_dir = TempDir::new().unwrap();
    let source = temp_dir.path().join("source");
    let destination = temp_dir.path().join("backups");

    fs::create_dir_all(&source).unwrap();
    let (changed_text, _nested_text, changed_binary, deleted_text) = make_fixture_tree(&source);

    let full_backup = backup::do_backup(&[source.as_path()], &destination, &[], &BackupOptions::default())
        .unwrap();

    fs::write(&changed_text, "root content changed\nline two\n").unwrap();
    force_newer_mtime(&changed_text);

    fs::write(&changed_binary, [0_u8, 1, 2, 3, 4, 5]).unwrap();
    force_newer_mtime(&changed_binary);

    fs::remove_file(&deleted_text).unwrap();

    let expected_diffs = backup::get_diffs(&full_backup).unwrap();

    let text_change = expected_diffs
        .iter()
        .find(|change| change.file_obj.filename == changed_text)
        .expect("expected text file change");
    assert_eq!(text_change.r#type, FileChangeType::Changed);
    assert!(matches!(
        text_change.change.as_ref(),
        Some(FileChangeData::Text(_))
    ));

    let binary_change = expected_diffs
        .iter()
        .find(|change| change.file_obj.filename == changed_binary)
        .expect("expected binary file change");
    assert_eq!(binary_change.r#type, FileChangeType::Changed);
    assert!(matches!(
        binary_change.change.as_ref(),
        Some(FileChangeData::Binary)
    ));

    let deleted_change = expected_diffs
        .iter()
        .find(|change| change.file_obj.filename == deleted_text)
        .expect("expected deleted file change");
    assert_eq!(deleted_change.r#type, FileChangeType::Deleted);
    assert!(deleted_change.change.is_none());

    let diff_options = BackupOptions::new(
        9,
        Some(full_backup.clone()),
        Some(destination.clone()),
        BackupVariant::Diff,
    );

    let diff_backup = backup::do_diff_backup(&full_backup, &destination, &diff_options).unwrap();

    assert!(diff_backup.exists());
    assert!(
        diff_backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".diff.zip")
    );

    let full_meta = MetaInfo::from_path(&full_backup).unwrap();
    let diff_meta = MetaInfo::from_path(&diff_backup).unwrap();
    assert_eq!(full_meta.id(), diff_meta.id());
    assert!(diff_meta.diff_backup());

    let mut archive = ZipArchive::new(File::open(&diff_backup).unwrap()).unwrap();
    assert!(archive.by_name("meta.info").is_ok());

    let changed_text_entry = find_archive_entry_by_filename(&archive, &changed_text);
    let mut diff_content = String::new();
    {
        let mut changed_text_file = archive.by_name(&changed_text_entry).unwrap();
        changed_text_file.read_to_string(&mut diff_content).unwrap();
    }
    assert!(!diff_content.is_empty());

    let changed_binary_entry = find_archive_entry_by_filename(&archive, &changed_binary);
    let mut changed_binary_content = Vec::new();
    {
        let mut changed_binary_file = archive.by_name(&changed_binary_entry).unwrap();
        changed_binary_file
            .read_to_end(&mut changed_binary_content)
            .unwrap();
    }
    assert_eq!(changed_binary_content, vec![0_u8, 1, 2, 3, 4, 5]);

    let deleted_entry = find_archive_entry_by_filename(&archive, &deleted_text);
    {
        let deleted_file_entry = archive.by_name(&deleted_entry).unwrap();
        assert_eq!(deleted_file_entry.size(), 0);
    }
}

#[test]
fn meta_info_fails_for_corrupt_zip() {
    let temp_dir = TempDir::new().unwrap();
    let broken_archive = temp_dir.path().join("broken.zip");

    fs::write(&broken_archive, b"this is not a zip file").unwrap();

    assert!(MetaInfo::from_path(&broken_archive).is_err());
}
