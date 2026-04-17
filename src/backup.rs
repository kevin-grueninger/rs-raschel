use std::{
    collections::BTreeMap,
    fmt::{Debug, Display},
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::RwLock,
};

use chrono::{DateTime, Local, Utc};
use fuzzy_matcher::FuzzyMatcher;
use itertools::Itertools;
use path_absolutize::Absolutize;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use tracing::{debug, error, info};
use uuid::Uuid;
use zip::{write::SimpleFileOptions, ZipWriter};

use rayon::{
    iter::IntoParallelRefIterator,
    prelude::{IndexedParallelIterator, ParallelIterator, ParallelSlice},
};

use crate::{
    diff,
    file::{self, to_archive_path},
};

use std::sync::{Mutex, OnceLock};

pub static BACKUP_STORAGE: OnceLock<Mutex<BackupStorage>> = OnceLock::new();

fn init_backup_storage() {
    BACKUP_STORAGE.get_or_init(|| {
        let storage_path = PathBuf::from("backup_storage.json");
        let storage = if storage_path.exists() {
            let file = File::open(&storage_path).expect("Failed to open backup storage file");
            let reader = BufReader::new(file);
            serde_json::from_reader(reader).expect("Failed to deserialize backup storage")
        } else {
            BackupStorage::new()
        };
        Mutex::new(storage)
    });
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupEntry {
    uid: Uuid,
    path: PathBuf,
    original_path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BackupStorage {
    entries: Vec<BackupEntry>,
}

impl BackupStorage {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn add_entry(&mut self, uid: Uuid, path: PathBuf, original_path: PathBuf) {
        self.entries.push(BackupEntry {
            uid,
            path,
            original_path,
        });
    }

    pub fn save_to_file(&self, file_path: &Path) -> std::io::Result<()> {
        let file = File::create(file_path)?;
        let writer = BufWriter::new(file);
        serde_json::to_writer_pretty(writer, &self)?;
        Ok(())
    }
}

/* CONSTANTS */

const COMPRESSION_LEVEL: i64 = 9;

/* TYPES AND GLOBALS */

fn serialize_hash<S>(hash: &Option<[u8; 32]>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match hash {
        Some(hash) => Ok(s.serialize_str(&hex::encode(hash))?),
        None => s.serialize_none(),
    }
}

fn deserialize_hash<'a, D>(d: D) -> Result<Option<[u8; 32]>, D::Error>
where
    D: Deserializer<'a>,
{
    match Option::<String>::deserialize(d)? {
        None => Ok(None),
        Some(s) if s == "null" => Ok(None),
        Some(s) => {
            let mut out = [0u8; 32];
            hex::decode_to_slice(s, &mut out).map_err(serde::de::Error::custom)?;
            Ok(Some(out))
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum FileType {
    Text,
    Binary,
    Image,
    Audio,
    Video,
    Archive,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileObj {
    pub filename: PathBuf,
    #[serde(default)]
    #[serde(serialize_with = "serialize_hash")]
    #[serde(deserialize_with = "deserialize_hash")]
    hash: Option<[u8; 32]>,
    timestamp: chrono::DateTime<Utc>,
    #[serde(default)]
    last_modified: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupOptions {
    compression_level: i64,
    // #[serde(flatten)]
    from: Option<PathBuf>,
    to: Option<PathBuf>,
    variant: BackupVariant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BackupVariant {
    Full,
    Diff,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            compression_level: COMPRESSION_LEVEL,
            from: None,
            to: None,
            variant: BackupVariant::Full,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaInfo {
    id: uuid::Uuid,
    version: String,
    options: BackupOptions,
    dirs: BTreeMap<PathBuf, Vec<FileObj>>,
    timestamp: chrono::DateTime<Local>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileChangeType {
    Added,
    Changed,
    Deleted,
}

impl Display for FileChangeType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Added => write!(f, "Added"),
            Self::Changed => write!(f, "Changed"),
            Self::Deleted => write!(f, "Deleted"),
        }
    }
}

#[derive(Debug)]
pub enum FileChangeData {
    Text(String), // inline in meta info
    Binary,       // stored as separate file
}

#[derive(Debug)]
pub struct FileChange {
    pub r#type: FileChangeType,
    pub file_obj: FileObj,
    pub change: Option<FileChangeData>,
}
/* IMPLEMENTATIONS */

impl BackupOptions {
    #[must_use]
    pub const fn new(
        compression_level: i64,
        from: Option<PathBuf>,
        to: Option<PathBuf>,
        variant: BackupVariant,
    ) -> Self {
        Self {
            compression_level,
            from,
            to,
            variant,
        }
    }
}

/* Options getters */

impl BackupOptions {
    #[must_use]
    pub const fn compression_level(&self) -> i64 {
        self.compression_level
    }

    #[must_use]
    pub const fn from(&self) -> Option<&PathBuf> {
        self.from.as_ref()
    }

    #[must_use]
    pub const fn to(&self) -> Option<&PathBuf> {
        self.to.as_ref()
    }

    #[must_use]
    pub const fn variant(&self) -> &BackupVariant {
        &self.variant
    }
}

// MetaInfo getters
impl MetaInfo {
    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.id
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    #[must_use]
    pub const fn diff_backup(&self) -> bool {
        match self.options.variant {
            BackupVariant::Diff => true,
            _ => false,
        }
    }

    #[must_use]
    pub const fn dirs(&self) -> &BTreeMap<PathBuf, Vec<FileObj>> {
        &self.dirs
    }

    #[must_use]
    pub const fn timestamp(&self) -> &DateTime<Local> {
        &self.timestamp
    }
}

impl MetaInfo {
    #[must_use]
    pub fn new(
        options: BackupOptions,
        dirs: BTreeMap<PathBuf, Vec<FileObj>>,
        timestamp: chrono::DateTime<Local>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            options,
            dirs,
            timestamp,
        }
    }

    #[must_use]
    pub fn from_path(path: &Path) -> crate::error::Result<Self> {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;

        let mut meta_info = String::new();
        archive
            .by_name("meta.info")?
            .read_to_string(&mut meta_info)?;

        let from_str = serde_json::from_str(&meta_info)?;
        Ok(from_str)
    }

    pub fn add_paths(&mut self, added_files: BTreeMap<PathBuf, Vec<FileObj>>) {
        self.dirs.extend(added_files);
    }

    pub fn from_archive<R>(archive: &mut zip::ZipArchive<R>) -> crate::error::Result<Self>
    where
        R: Read + Seek,
    {
        let mut meta_info = String::new();
        {
            archive
                .by_name("meta.info")?
                .read_to_string(&mut meta_info)?;
        }

        let from_str = serde_json::from_str(&meta_info)?;
        Ok(from_str)
    }
    fn from_diff_path(
        reference_backup: &Path,
        diffs: &[FileChange],
        timestamp: &DateTime<Local>,
        options: &BackupOptions,
    ) -> crate::error::Result<Self> {
        let mut archive = zip::ZipArchive::new(File::open(reference_backup)?)?;

        let mut meta_info = String::new();
        {
            archive
                .by_name("meta.info")?
                .read_to_string(&mut meta_info)?;
        }

        let Self {
            id,
            version,
            options: _,
            mut dirs,
            timestamp,
        } = serde_json::from_str(&meta_info)?;
        dirs.clear();

        let diffs = diffs
            .iter()
            .map(|change| (change.file_obj.filename.clone(), change.file_obj.clone()))
            .into_group_map();

        dirs.extend(diffs);
        Ok(Self {
            id,
            version,
            options: options.clone(),
            dirs,
            timestamp,
        })
    }
}

impl FileObj {
    pub fn from_path(path: &Path) -> crate::error::Result<Self> {
        let timestamp = Utc::now();
        let hash = Some(get_file_hash(path)?);
        let last_modified = datetime_from_last_modified(path);
        Ok(Self {
            filename: path.to_path_buf(),
            hash,
            timestamp,
            last_modified,
        })
    }
}

impl FileChange {
    fn new(r#type: FileChangeType, file_obj: FileObj, change: FileChangeData) -> Self {
        Self {
            r#type,
            file_obj,
            change: Some(change),
        }
    }

    fn from_path_change(path: &Path, change: FileChangeData) -> crate::error::Result<Self> {
        Ok(Self {
            r#type: FileChangeType::Changed,
            file_obj: make_file_obj(path)?,
            change: Some(change),
        })
    }

    fn from_deleted(path: &Path) -> Self {
        let timestamp = Utc::now();
        let hash = None;
        let last_modified = None;

        let file_obj = FileObj {
            filename: path.to_path_buf(),
            hash,
            timestamp,
            last_modified,
        };

        Self {
            r#type: FileChangeType::Deleted,
            file_obj,
            change: None,
        }
    }
}
/* #region Trait impls */

/* #endregion Trait impls */

/* #region Global fns */

fn collect_files(root_path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut collected_paths = Vec::new();

    for dir in (std::fs::read_dir(root_path)?).flatten() {
        let path = dir.path();
        if path.is_file() {
            collected_paths.push(path);
        } else if let Ok(files) = collect_files(&path) {
            collected_paths.extend(files.into_iter());
        }
    }
    Ok(collected_paths)
}

fn get_file_hash(path: &Path) -> std::io::Result<[u8; 32]> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let _ = std::io::copy(&mut reader, &mut hasher)?;
    let mut buf = [0; 32];
    buf.copy_from_slice(&hasher.finalize());
    Ok(buf)
}

fn make_file_obj(path: &Path) -> std::io::Result<FileObj> {
    // let hash = sha2::Sha512_256::try_from("value");
    let timestamp = Utc::now();
    let hash = Some(get_file_hash(path)?);
    let last_modified = datetime_from_last_modified(path);
    Ok(FileObj {
        filename: path.to_path_buf(),
        hash,
        timestamp,
        last_modified,
    })
}

fn datetime_from_last_modified(path: &Path) -> Option<DateTime<Utc>> {
    std::fs::metadata(path)
        .ok()
        .map(|lm| (filetime::FileTime::from_last_modification_time(&lm)).unix_seconds())
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
}

fn make_out_path(out_path: &Path, meta_info: &MetaInfo, timestamp: &DateTime<Local>) -> PathBuf {
    let timestamp = make_file_time(timestamp);
    out_path.join(format!("{id}_{timestamp}.zip", id = meta_info.id))
}

fn make_file_time(timestamp: &DateTime<Local>) -> String {
    let timestamp = timestamp.format("%Y_%m_%d_%H_%M_%S").to_string();
    timestamp
}

fn write_zip_temp_dir(
    timestamp: DateTime<Local>,
    paths: &[Vec<PathBuf>],
    compression_level: i64,
) -> (String, Vec<String>) {
    let temp_dir = format!("temp_{}_{}", make_file_time(&timestamp), Uuid::new_v4());
    fs::create_dir_all(&temp_dir).unwrap();

    let pp = paths.iter().flatten().collect_vec();
    let mut temps = Vec::new();

    let n_files = pp.clone().len();
    let counter = std::sync::atomic::AtomicI32::new(0);
    info!("Writing {n_files} files");

    let td = RwLock::new(temp_dir.clone());

    let max_chunk_size = 48;
    let chunk_size = if pp.len() < max_chunk_size {
        pp.len()
    } else {
        pp.len() / 48
    };
    pp.par_chunks(chunk_size)
        .map(move |root| {
            let mut buffer = Vec::new();

            let op = format!("{}/{}.zip.part", td.read().unwrap(), uuid::Uuid::new_v4());
            let mut archive: ZipWriter<BufWriter<File>> =
                ZipWriter::new(BufWriter::new(File::create_new(&op).unwrap()));

            #[allow(clippy::cast_possible_truncation)]
            #[allow(clippy::cast_possible_wrap)]
            let len = root.len() as i32;
            for path in root {
                let archive_path = crate::file::to_archive_path(path);
                archive
                    .start_file_from_path(
                        archive_path,
                        SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated)
                            .compression_level(Some(compression_level)),
                    )
                    .unwrap();
                let file = File::open(path).unwrap();
                let mut reader = BufReader::new(file);

                let _ = std::io::copy(&mut reader, &mut buffer);
                let _ = archive.write(&buffer);
                buffer.clear();
            }
            let x = counter.fetch_add(len, std::sync::atomic::Ordering::Relaxed) + len;
            eprint!("\r{x}/{n_files} files written{:50}", ' ');
            op
        })
        .collect_into_vec(&mut temps);
    (temp_dir, temps)
}

pub fn do_backup(
    paths_to_backup: &[&Path],
    target_dir: &Path,
    excluded_paths: &[&Path],
    options: &BackupOptions,
) -> std::io::Result<PathBuf> {
    init_backup_storage();

    if !target_dir.exists() {
        std::fs::create_dir_all(target_dir)?;
    }
    let t0 = std::time::Instant::now();

    let paths_to_backup = paths_to_backup
        .iter()
        .map(|p| p.absolutize().map(|p| p.to_path_buf()))
        .collect::<std::io::Result<Vec<PathBuf>>>()?;

    let timestamp = Local::now();
    let mut meta_info = MetaInfo::new(options.clone(), BTreeMap::new(), timestamp);

    let out_path = make_out_path(target_dir, &meta_info, &timestamp);

    let paths: Vec<Vec<PathBuf>> = paths_to_backup
        .iter()
        .map(|p| collect_files(p))
        .collect::<std::io::Result<Vec<Vec<PathBuf>>>>()
        .inspect_err(|err| {
            error!("Some files could not be read: {err}");
        })?;

    // write and compress files to temp dir
    let (temp_dir, temp_zips) = write_zip_temp_dir(timestamp, &paths, options.compression_level);

    let mut archive: ZipWriter<BufWriter<File>> =
        ZipWriter::new(BufWriter::new(File::create_new(&out_path)?));

    // copy the tempfiles into the target zip
    for temp in temp_zips {
        let temp_archive = zip::ZipArchive::new(BufReader::new(File::open(&temp)?))?;
        archive.merge_archive(temp_archive)?;
        fs::remove_file(&temp)?;
    }
    //clean up the temp dir
    fs::remove_dir_all(temp_dir)?;

    let root_fileobj_iter = file::exclude_files(&paths_to_backup, &paths, excluded_paths);

    let meta_info_dirs = root_fileobj_iter.flat_map(
        /* TODO! we might be swallowing all the errors */
        |(root, paths)| -> crate::error::Result<(PathBuf, Vec<FileObj>)> {
            let file_objs: Vec<FileObj> = paths
                .iter()
                .map(|path| FileObj::from_path(path))
                .map(|res| {
                    res.and_then(|file_obj| {
                        file::strip_slice_root_prefixes(root, &[file_obj.filename.clone()])
                            .next()
                            .unwrap_or_else(|| {
                                Err(crate::error::BackupError::from(std::io::Error::new(
                                    std::io::ErrorKind::Other,
                                    "Failed to strip prefix",
                                )))
                            })
                            .map(|stripped_path| {
                                let mut file_obj = file_obj;
                                file_obj.filename = stripped_path.to_path_buf();
                                file_obj
                            })
                    })
                })
                .take_while(Result::is_ok)
                .collect::<Result<_, _>>()?; // break on first error

            Ok((root.clone(), file_objs))
        },
    );
    meta_info.dirs.extend(meta_info_dirs);
    archive.start_file(
        "meta.info",
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(options.compression_level)),
    )?;
    archive.write_all(&serde_json::to_vec_pretty(&meta_info)?)?;
    let t1 = std::time::Instant::now();
    info!("\ntook: {} ms", (t1 - t0).as_millis());

    // Add entry to global storage
    let mut backup_storage = BACKUP_STORAGE.get().unwrap().lock().unwrap();
    for path in paths_to_backup {
        backup_storage.add_entry(meta_info.id, out_path.clone(), path.clone());
    }

    Ok(out_path)
}

/// Find files that are in the original dir but not in the backup
/// e.g files that have been added
fn get_added_files(meta_info: &MetaInfo) -> crate::error::Result<BTreeMap<PathBuf, Vec<PathBuf>>> {
    // Iterate over directories and files in the metadata
    let backup_diff_map: BTreeMap<PathBuf, Vec<PathBuf>> = meta_info
        .dirs
        .par_iter()
        .map(|(dir, files)| -> Result<(PathBuf, Vec<PathBuf>), _> {
            //collect files in the original directory
            let original_files = collect_files(dir)?;

            //find files that are in the original dir but not in the backup
            let collected_paths = original_files
                .iter()
                .filter(|file| !files.iter().any(|file_obj| &&file_obj.filename == file))
                .cloned()
                .collect_vec();

            //add the files to the added_files map
            Ok((dir.clone(), collected_paths))
        })
        .collect::<Result<_, _>>()
        .map_err(|e: std::io::Error| {
            error!("Error while collecting added files: {e}");
            e
        })?;
    Ok(backup_diff_map)
}

pub fn get_diffs(archive_path: &Path) -> crate::error::Result<Vec<FileChange>> {
    /* get meta_info from archive  */
    let mut archive = zip::ZipArchive::new(BufReader::new(File::open(archive_path)?))?;
    let mut meta_info = MetaInfo::from_archive(&mut archive)?;
    let mut changed_dirs = Vec::new();

    // let added_files: BTreeMap<PathBuf, Vec<FileObj>> = get_added_files(&meta_info)?
    //     .into_iter()
    //     .map(|(dir, files)| {
    //         let file_objs = files
    //             .into_iter()
    //             .map(|path| FileObj::from_path(&path))
    //             .collect::<Result<Vec<FileObj>, _>>()?;
    //         Ok::<(PathBuf, Vec<FileObj>), crate::error::BackupError>((dir, file_objs))
    //     })
    //     .collect::<Result<BTreeMap<_, _>, _>>()?;
    // meta_info.add_paths(added_files);

    for (dir, files) in meta_info.dirs {
        for file in files {
            let path = dir.join(&file.filename);

            if path.exists() {
                let last_modified = datetime_from_last_modified(&path).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("Could not get last modified time for '{}'", path.display()),
                    )
                })?;
                if let Some(file_last_modified) = file.last_modified {
                    if last_modified > file_last_modified {
                        let new_file = File::open(&path)?;
                        let Ok(archive_file) = archive.by_name(
                            to_archive_path(&path)
                                .display()
                                .to_string()
                                .replace('\\', "/")
                                .as_str(),
                        ) else {
                            error!(
                                "Found file in index, but not in archive: {}",
                                path.display()
                            );
                            continue;
                        };

                        let file_type = get_file_type(&path)?;

                        if file_type == FileType::Binary {
                            debug!("{} is binary", path.display());
                            changed_dirs
                                .push(FileChange::from_path_change(&path, FileChangeData::Binary)?);
                        } else {
                            debug!("{} is text", path.display());
                            let change = diff::file_diffs_str(archive_file, new_file)?;
                            changed_dirs.push(FileChange::from_path_change(
                                &path,
                                FileChangeData::Text(change),
                            )?);
                        }
                    }
                } else {
                    panic!("{} was deleted before??", file.filename.display())
                }
            } else {
                info!("{} was deleted", path.display());
                changed_dirs.push(FileChange::from_deleted(path.as_path()));
            }
        }
    }
    Ok(changed_dirs)
}

fn get_file_type(path: &PathBuf) -> crate::error::Result<FileType> {
    // is file binary?
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let _ = std::io::copy(&mut reader, &mut buffer);
    let is_binary = buffer.iter().any(|&b| b == 0);
    if is_binary {
        return Ok(FileType::Binary);
    }
    // is file text?
    String::from_utf8(buffer)
        .map(|_| FileType::Text)
        .map_err(|e| crate::error::BackupError::Other(e.into()))
}

pub fn do_diff_backup(
    reference_backup: &Path,
    target_dir: &Path,
    options: &BackupOptions,
) -> crate::error::Result<PathBuf> {
    init_backup_storage();

    if !reference_backup.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("'{}' does not exist.", reference_backup.display()),
        )
        .into());
    }

    let diffs = get_diffs(reference_backup)?;

    let timestamp = chrono::Local::now();
    let meta_info = MetaInfo::from_diff_path(reference_backup, &diffs, &timestamp, options)?;
    let mut out_path = make_out_path(target_dir, &meta_info, &chrono::Local::now());
    out_path.set_extension("diff.zip");
    let mut archive = ZipWriter::new(BufWriter::new(File::create_new(&out_path)?));
    archive.start_file(
        "meta.info",
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(options.compression_level)),
    )?;
    archive.write_all(&serde_json::to_vec_pretty(&meta_info)?)?;
    zip_write_diffs(&mut archive, &diffs)?;

    // Add entry to global storage
    BACKUP_STORAGE.get().unwrap().lock().unwrap().add_entry(
        meta_info.id,
        out_path.clone(),
        reference_backup.to_path_buf(),
    );

    Ok(out_path)
}

fn zip_write_diffs(
    archive: &mut ZipWriter<impl Write + Seek>,
    diffs: &[FileChange],
) -> std::io::Result<()> {
    for FileChange {
        r#type: _,
        file_obj,
        change,
    } in diffs
    {
        archive.start_file_from_path(
            file_obj.filename.as_path(),
            SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(COMPRESSION_LEVEL)),
        )?;
        match change {
            Some(FileChangeData::Text(text)) => {
                archive.write_all(text.as_bytes())?;
            }
            Some(FileChangeData::Binary) => {
                let file = File::open(&file_obj.filename)?;
                let mut reader = BufReader::new(file);
                let mut buffer = Vec::new();
                let _ = std::io::copy(&mut reader, &mut buffer);
                archive.write_all(&buffer)?;
            }
            None => (),
        }
    }
    Ok(())
}

/// Lists the backups stored in the specified backup file.
///
/// # Arguments
///
/// * `backup_file` - The path to the backup file.
///
/// # Errors
///
/// Returns an error if there is a problem reading the backup file or parsing its contents.
pub fn list_backups(backup_file: &Path) -> crate::error::Result<Vec<PathBuf>> {
    let mut archive = zip::ZipArchive::new(File::open(backup_file)?)?;
    let meta_info = MetaInfo::from_archive(&mut archive)?;
    let mut files = Vec::new();
    for (dir, file_objs) in meta_info.dirs {
        for file_obj in file_objs {
            files.push(dir.join(file_obj.filename));
        }
    }
    Ok(files)
}

/// Searches for a file object within the metadata information.
///
/// This function iterates over the directories and their associated file objects,
/// looking for a file object that matches the specified filename. If the file object
/// is found, it is returned. If not, an error of kind `NotFound` is returned with a
/// message indicating that the file was not found in the backup.
///
/// # Arguments
/// - `backup_file` - The path to the backup file.
/// - `file` - The path to the file to search for.
/// - `out_dir` - The path to the directory where the file will be extracted.
///
/// # Panics
///
/// # Returns
/// - `Result<&FileObject, std::io::Error>`: A reference to the found file object or an error if the file is not found.
///
/// # Errors
/// - Returns an error of kind `NotFound` if the file is not found in the backup.
pub fn exctract_file(backup_file: &Path, file: &Path, out_dir: &Path) -> crate::error::Result<()> {
    let mut archive = zip::ZipArchive::new(File::open(backup_file)?)?;
    let meta_info = MetaInfo::from_archive(&mut archive)?;
    let file_obj = meta_info
        .dirs
        .iter()
        .flat_map(|(_root, file_objs)| file_objs.iter())
        .find(|file_obj| file_obj.filename == file)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("File '{}' not found in backup", file.display()),
            )
        })?;
    let mut archive_file = archive.by_name(to_archive_path(file).to_str().unwrap())?;
    let out_path = out_dir.join(&file_obj.filename);
    let mut out_file = File::create_new(&out_path)?;
    std::io::copy(&mut archive_file, &mut out_file)?;
    Ok(())
}

pub fn fuzzy_find(backup_file: &Path, file: &Path) -> crate::error::Result<Vec<String>> {
    let mut archive = zip::ZipArchive::new(File::open(backup_file)?)?;
    let meta_info = MetaInfo::from_archive(&mut archive)?;
    let mut files = Vec::new();
    let matcher = fuzzy_matcher::skim::SkimMatcherV2::default();
    for (dir, file_objs) in meta_info.dirs {
        for file_obj in file_objs {
            if let Some(score) = matcher.fuzzy_match(
                &file_obj.filename.display().to_string(),
                &file.display().to_string(),
            ) {
                info!(
                    "Found file with score {}: {}",
                    score,
                    file_obj.filename.display()
                );
                files.push((score, dir.join(file_obj.filename).display().to_string()));
            }
        }
    }
    info!("Found {} files", files.len());
    files.sort_by(|(a, _), (b, _)| b.cmp(a));
    Ok(files.into_iter().map(|(_, file)| file).collect())
}

/* #endregion Global fns */

#[cfg(test)]
mod test {
    use std::{env::temp_dir, sync::OnceLock};

    use super::*;
    use fs::{create_dir, create_dir_all};
    use rand::prelude::*;
    use rstest::{fixture, rstest};

    #[fixture]
    fn random_length() -> usize {
        thread_rng().gen_range(10..1024)
    }

    #[fixture]
    fn generate_text(#[from(random_length)] length: usize) -> String {
        let mut rng = rand::thread_rng();

        rand::distributions::Alphanumeric
            .sample_iter(&mut rng)
            .take(length)
            .map(char::from)
            .collect()
    }

    #[fixture]
    fn random_temp_dir() -> &'static Path {
        static ONCE: OnceLock<PathBuf> = OnceLock::new();
        ONCE.get_or_init(|| {
            let path = {
                let temp = temp_dir(); //"%Y_%m_%d_%H_%M_%S"
                PathBuf::from(format!(
                    "{}raschel-{}-{}",
                    temp.display(),
                    chrono::Local::now().format("%Y-%m-%d"),
                    uuid::Uuid::new_v4()
                ))
            };
            create_dir_all(&path).unwrap();
            _setup_test_dir(&path);
            info!("{}", path.display());
            path
        })
    }

    fn generate_file_with_text(dir: &Path, num_chars: usize) -> std::io::Result<()> {
        let file = File::create_new(format!("{}/{}", dir.display(), uuid::Uuid::new_v4()))?;
        let mut bw = BufWriter::new(file);
        let text = generate_text(num_chars);
        let buf = text.as_bytes();
        bw.write_all(buf)
    }

    fn _setup_test_dir_rec(root: &Path, max_depth: usize, max_files: usize) {
        if max_depth == 0 {
            return;
        }

        let mut rng = rand::thread_rng();
        // Create some files
        for _i in 0..rng.gen_range(0..max_files) {
            generate_file_with_text(root, rng.gen_range(0..=4096)).unwrap();
        }
        //create some subdirs
        if max_depth == 1 {
            return;
        }
        for _i in 0..rng.gen_range(0..10) {
            let dir_path = PathBuf::from(format!("{}/{}", root.display(), uuid::Uuid::new_v4()));
            create_dir(&dir_path).unwrap();
            _setup_test_dir_rec(&dir_path, max_depth - 1, max_files);
        }
    }

    fn _setup_test_dir(root: &Path) {
        _setup_test_dir_rec(root, 3, 25);
    }

    #[test]
    fn test_deserialize_meta_info() {
        let source_dir = temp_dir().join(format!("raschel-meta-src-{}", uuid::Uuid::new_v4()));
        let out_dir = temp_dir().join(format!("raschel-meta-out-{}", uuid::Uuid::new_v4()));

        create_dir_all(&source_dir).unwrap();
        std::fs::write(source_dir.join("meta.txt"), "meta info roundtrip").unwrap();

        let backup = do_backup(
            &[source_dir.as_path()],
            &out_dir,
            &[],
            &BackupOptions::default(),
        )
        .unwrap();

        let meta_info = MetaInfo::from_path(&backup).unwrap();
        assert_eq!(meta_info.version(), env!("CARGO_PKG_VERSION"));
        assert!(!meta_info.dirs().is_empty());

        std::fs::remove_file(&backup).unwrap();
        std::fs::remove_dir_all(&source_dir).unwrap();
        std::fs::remove_dir_all(&out_dir).unwrap();
    }

    #[rstest]
    fn test_backup_single_dir(#[from(random_temp_dir)] path: &Path) {
        let out_dir = temp_dir().join(format!("raschel-test-{}", uuid::Uuid::new_v4()));
        // run test
        eprintln!("Testing backup in '{}'", path.display());
        eprintln!("====================================================");
        init_backup_storage();
        let backup = do_backup(
            &[path],
            &out_dir,
            &[],
            &BackupOptions {
                compression_level: 9,
                variant: BackupVariant::Full,
                from: Some(path.to_path_buf()),
                to: Some(out_dir.clone()),
            },
        )
        .unwrap();
        eprintln!("====================================================");

        // Check
        let original_files = collect_files(path).unwrap();
        let original_files = file::strip_slice_root_prefixes(path, &original_files)
            .map(|res| res.map(Path::to_path_buf))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let backup_files = MetaInfo::from_path(&backup).unwrap().dirs;
        let backup_files = backup_files
            .iter()
            .flat_map(|(_root, file_objects)| {
                file_objects.iter().map(|fo| &fo.filename).collect_vec()
            })
            .collect_vec();
        for file in backup_files {
            assert!(original_files.contains(file));
        }
        // cleanup
        std::fs::remove_file(&backup)
            .unwrap_or_else(|_| panic!("Could not remove backup file '{}'", backup.display()));
    }

    #[rstest]
    fn test_diff_backup(#[from(random_temp_dir)] path: &Path) {
        let out_dir = temp_dir().join(format!("raschel-test-{}", uuid::Uuid::new_v4()));
        let backup = do_backup(
            &[path],
            &out_dir,
            &[],
            &BackupOptions {
                compression_level: 9,
                variant: BackupVariant::Full,
                from: Some(path.to_path_buf()),
                to: Some(out_dir.clone()),
            },
        )
        .unwrap();

        // Change some files
        let original_files = collect_files(path).unwrap();
        let mut rng = rand::thread_rng();
        let changed_files = original_files.choose_multiple(&mut rng, 10).collect_vec();
        let mut changes = Vec::with_capacity(changed_files.len());

        for file in changed_files {
            if rng.gen_ratio(1, 10) {
                std::fs::remove_file(file).expect("Could not delete file");
                changes.push(FileChange::from_deleted(file));
            } else {
                let file_handle = File::options().append(true).open(file).unwrap_or_else(|_| {
                    panic!("Could not open '{}'", file.display());
                });
                let text = generate_text(512);
                write!(&file_handle, "{text}")
                    .unwrap_or_else(|_| panic!("Could not write to '{}'", file.display()));
                changes
                    .push(FileChange::from_path_change(file, FileChangeData::Text(text)).unwrap());
            }
        }
        // run diff backup
        let diff_backup = do_diff_backup(
            &backup,
            &out_dir,
            &BackupOptions {
                compression_level: 9,
                variant: BackupVariant::Diff,
                from: Some(backup.to_path_buf()),
                to: Some(out_dir.clone()),
            },
        )
        .unwrap();
        //check
        let diffs = get_diffs(&diff_backup).unwrap();

        for FileChange {
            r#type,
            file_obj,
            change,
        } in diffs
        {
            //TODO! for now just see wether the file and type are correct
            let f = changes
                .iter()
                .find(|change| change.file_obj.filename == file_obj.filename);
            assert!(f.is_some());
            let f = f.unwrap();
            assert_eq!(f.r#type, r#type);
        }
    }
}
