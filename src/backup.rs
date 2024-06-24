use std::{
    collections::BTreeMap,
    fmt::Debug,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::RwLock,
};

use chrono::{
    format::{DelayedFormat, Item},
    DateTime, Local, Utc,
};
use itertools::*;
use path_absolutize::Absolutize;
use rayon::prelude::*;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use tracing::error;
use uuid::Uuid;
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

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
    match String::deserialize(d)?.as_str() {
        "null" => Ok(None),
        s => {
            let mut out = [0u8; 32];
            hex::decode_to_slice(s, &mut out).unwrap();
            Ok(Some(out))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileObj {
    filename: PathBuf,
    #[serde(default)]
    #[serde(serialize_with = "serialize_hash")]
    #[serde(deserialize_with = "deserialize_hash")]
    hash: Option<[u8; 32]>,
    timestamp: chrono::DateTime<Utc>,
    #[serde(default)]
    last_modified: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MetaInfo {
    id: uuid::Uuid,
    version: String,
    diff_backup: bool,
    dirs: BTreeMap<PathBuf, Vec<FileObj>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileChangeType {
    Changed,
    Deleted,
}

#[derive(Debug)]
struct FileChange {
    r#type: FileChangeType,
    file_obj: FileObj,
    change: Option<Vec<u8>>,
}
/* IMPLEMENTATIONS */

impl MetaInfo {
    pub fn new(diff_backup: bool, dirs: BTreeMap<PathBuf, Vec<FileObj>>) -> Self {
        Self {
            id: Uuid::new_v4(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            diff_backup,
            dirs,
        }
    }

    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;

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
        diffs: &[(PathBuf, FileChangeType)],
    ) -> std::io::Result<Self> {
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
            diff_backup: _,
            mut dirs,
        } = serde_json::from_str(&meta_info)?;
        dirs.clear();

        let diffs = diffs
            .iter()
            .map(|(p, c)| FileObj::from_path(p).map(|fo| (p.clone(), fo))) // !!! TODO FIXME return FileChane objects instead of FileChangeType
            .filter_map(std::result::Result::ok)
            .into_group_map();
        dirs.extend(diffs);
        Ok(Self {
            id,
            version,
            diff_backup: true,
            dirs,
        })
    }
}

impl FileObj {
    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        let timestamp = Utc::now();
        let hash = Some(get_file_hash(path)?);
        let last_modified = std::fs::metadata(path)
            .ok()
            .map(|lm| lm.last_write_time())
            .and_then(|lm| i64::try_from(lm).ok())
            .map(|lm| DateTime::from_timestamp_nanos(lm));
        Ok(Self {
            filename: path.to_path_buf(),
            hash,
            timestamp,
            last_modified,
        })
    }
}

impl FileChange {
    fn new(r#type: FileChangeType, file_obj: FileObj, change: Vec<u8>) -> Self {
        Self {
            r#type,
            file_obj,
            change: Some(change),
        }
    }

    fn from_path(path: &Path, backup_data: &[u8]) -> std::io::Result<Self> {
        let change = diff_match_patch::Diff:: ;
        Self {
            r#type: FileChangeType::Changed,
            file_obj: make_file_obj(path),
            change: ,
        }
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

impl TryFrom<&Path> for FileObj {
    type Error = std::io::Error;

    fn try_from(path: &Path) -> Result<Self, Self::Error> {
        Self::from_path(path)
    }
}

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
    let hash = get_file_hash(path)?;
    let last_modified = std::fs::metadata(path)
        .ok()
        .map(|lm| lm.last_write_time())
        .and_then(|lm| i64::try_from(lm).ok())
        .map(|lm| DateTime::from_timestamp_nanos(lm));
    Ok(FileObj {
        filename: path.to_path_buf(),
        hash,
        timestamp,
        last_modified,
    })
}

fn make_out_path(out_path: &Path, meta_info: &MetaInfo, timestamp: &DateTime<Local>) -> PathBuf {
    let timestamp = make_file_time(timestamp);

    PathBuf::from(format!(
        "{dir}/{id}_{timestamp}.zip",
        dir = out_path.display(),
        id = meta_info.id
    ))
}

fn make_file_time(timestamp: &DateTime<Local>) -> String {
    let timestamp = timestamp.format("%Y_%m_%d_%H_%M_%S").to_string();
    timestamp
}

fn write_zip_temp_dir(timestamp: DateTime<Local>, paths: &[Vec<PathBuf>]) -> (String, Vec<String>) {
    let temp_dir = format!("temp_{}", make_file_time(&timestamp));
    fs::create_dir_all(&temp_dir).unwrap();
    let pp = paths.iter().flatten().collect_vec();
    let mut temps = Vec::new();

    let n_files = pp.clone().len();
    let counter = std::sync::atomic::AtomicI32::new(0);
    eprintln!("Writing {n_files} files");

    let td = RwLock::new(temp_dir.clone());

    pp.par_chunks(pp.len() / 48)
        .map(move |root| {
            let mut buffer = Vec::new();

            let op = format!("{}/{}.zip.part", td.read().unwrap(), uuid::Uuid::new_v4());
            // eprintln!("{}", op);
            let mut archive: ZipWriter<BufWriter<File>> =
                ZipWriter::new(BufWriter::new(File::create_new(&op).unwrap()));

            #[allow(clippy::cast_possible_truncation)]
            #[allow(clippy::cast_possible_wrap)]
            let len = root.len() as i32;
            for path in root {
                // eprintln!("{}", path.display());
                archive
                    .start_file_from_path(
                        path,
                        SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated)
                            .compression_level(Some(COMPRESSION_LEVEL)),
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
    excluded_paths: Option<&[&Path]>,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(target_dir)?;
    let t0 = std::time::Instant::now();

    let paths_to_backup = paths_to_backup
        .iter()
        .map(|p| p.absolutize().map(|p| p.to_path_buf()))
        .collect::<std::io::Result<Vec<PathBuf>>>()?;

    let timestamp = Local::now();
    let mut meta_info = MetaInfo::new(false, BTreeMap::new());

    let out_path = make_out_path(target_dir, &meta_info, &timestamp);

    let paths: Vec<Vec<PathBuf>> = paths_to_backup
        .iter()
        .map(|p| collect_files(p))
        .collect::<std::io::Result<Vec<Vec<PathBuf>>>>()
        .inspect_err(|err| {
            eprintln!("Some files could not be read: {err}");
        })?;

    // write and compress files to temp dir
    let (temp_dir, temp_zips) = write_zip_temp_dir(timestamp, &paths);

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

    let excluded_paths = excluded_paths.unwrap_or(&[]);
    let root_fileobj_iter = exclude_files(&paths_to_backup, &paths, excluded_paths);

    let meta_info_dirs = root_fileobj_iter.flat_map(
        /* TODO! we might be swallowing all the errors */
        |(root, paths)| strip_slice_root_prefixes(root, paths).map(|paths| (root.clone(), paths)),
    );

    meta_info.dirs.extend(meta_info_dirs);
    archive.start_file(
        "meta.info",
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(COMPRESSION_LEVEL)),
    )?;
    archive.write_all(&serde_json::to_vec_pretty(&meta_info)?)?;
    let t1 = std::time::Instant::now();
    eprintln!("\ntook: {} ms", (t1 - t0).as_millis());
    Ok(out_path)
}

fn strip_slice_root_prefixes(root: &Path, paths: &[PathBuf]) -> std::io::Result<Vec<FileObj>> {
    paths
        .iter()
        .map(|path| stip_root_prefix(root, path))
        .collect()
}

fn stip_root_prefix(root: &Path, path: &Path) -> std::io::Result<FileObj> {
    let relative_path = path
        .strip_prefix(root)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    FileObj::from_path(relative_path)
}

fn exclude_files<'a>(
    paths_to_backup: &'a [PathBuf],
    paths: &'a [Vec<PathBuf>],
    excluded_paths: &'a [&'a Path],
) -> impl Iterator<Item = (&'a PathBuf, &'a Vec<PathBuf>)> + 'a {
    paths_to_backup
        .iter()
        .zip(paths)
        .filter_map(|(paths_to_backup, p)| {
            if p.iter().any(|pp| !excluded_paths.contains(&pp.as_path())) {
                Some((paths_to_backup, p))
            } else {
                None
            }
        })
}

pub fn get_diffs(archive_path: &Path) -> std::io::Result<Vec<(PathBuf, FileChangeType)>> {
    /* get meta_info from archive  */
    let meta_info = MetaInfo::from_path(archive_path)?;
    let mut changed_dirs = Vec::new();
    for (dir, files) in meta_info.dirs {
        for file in files {
            let path = dir.join(&file.filename);
            if path.exists() {
                let last_modified = {
                    let time: i64 = std::fs::metadata(&path)?
                        .last_write_time()
                        .try_into()
                        .expect("Could not convert u64 to i64.");
                    DateTime::from_timestamp_nanos(time)
                };
                if let Some(file_last_modified) = file.last_modified {
                    if last_modified > file_last_modified {
                        changed_dirs.push((path, FileChangeType::Changed));
                    }
                } else {
                    panic!("{} was deleted before??", file.filename.display())
                }
            } else {
                changed_dirs.push((path, FileChangeType::Deleted));
            }
        }
    }
    Ok(changed_dirs)
}

pub fn do_diff_backup(reference_backup: &Path, target_dir: &Path) -> std::io::Result<PathBuf> {
    if !reference_backup.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("'{}' does not exist.", reference_backup.display()),
        ));
    }

    let diffs = get_diffs(reference_backup)?;

    let meta_info = MetaInfo::from_diff_path(reference_backup, &diffs)?;
    let out_path = make_out_path(target_dir, &meta_info, &chrono::Local::now());
    let mut archive = ZipWriter::new(BufWriter::new(File::create_new(&out_path)?));
    archive.start_file(
        "meta.info",
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(COMPRESSION_LEVEL)),
    )?;
    archive.write_all(&serde_json::to_vec_pretty(&meta_info)?)?;
    zip_write_diffs(&mut archive, &diffs)?;

    Ok(out_path)
}

fn zip_write_diffs(
    archive: &mut ZipWriter<impl Write + Seek>,
    diffs: &[(PathBuf, FileChangeType)],
) -> std::io::Result<()> {
    for (path, change) in diffs {
        archive.start_file_from_path(
            path.clone(),
            SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(COMPRESSION_LEVEL)),
        )?;
        archive.write_all(&"TODO".bytes().collect_vec()); // TODO serialize changes
    }
    Ok(())
}

/* #endregion Global fns */

#[cfg(debug_assertions)]
pub mod tests {
    #![allow(unused_imports)]
    use super::*;

    #[test]
    fn test_deserialize_meta_info() {
        let path =
            "e:/CodeRepo/py-raschel/a62decf4-90fb-494e-aae3-75518b805390_2024_06_02_01_06_00.zip";
        let meta_info = MetaInfo::from_path(Path::new(path)).unwrap();
        dbg!(meta_info);
    }

    #[test]
    fn test_backup() {
        do_backup(&[Path::new(".")], Path::new("./"), None).unwrap();
    }

    #[test]
    fn test_get_diff() {
        let changes = get_diffs(Path::new(
            "f740482a-0528-4cfa-8451-95c749dc5c4c_2024_06_11_12_41_53.519136700_UTC.zip",
        ))
        .unwrap();

        // let changes = changes
        //     .into_iter()
        //     .filter(|(_, c)| c == &FileChange::Changed)
        //     .collect_vec();

        for (file, change) in changes {
            let verb = match change {
                FileChangeType::Changed => "changed",
                FileChangeType::Deleted => "deleted",
            };
            eprintln!("{} was {verb}.", file.display());
        }
    }

    #[test]
    fn test_diff_backup() {
        let out_path = do_diff_backup(
            Path::new("f740482a-0528-4cfa-8451-95c749dc5c4c_2024_06_11_12_41_53.519136700_UTC.zip"),
            Path::new("./"),
        )
        .unwrap();
    }
}
