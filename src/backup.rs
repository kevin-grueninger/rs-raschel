use std::{
    collections::BTreeMap,
    fmt::{Debug, Display},
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::RwLock,
};

use chrono::{DateTime, Local, Utc};
use itertools::Itertools;
use path_absolutize::Absolutize;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::{write::SimpleFileOptions, ZipWriter};

use rayon::prelude::{IndexedParallelIterator, ParallelIterator, ParallelSlice};

use crate::{
    diff, error,
    file::{self, to_archive_path},
};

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

impl Display for FileChangeType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileChangeType::Changed => write!(f, "Changed"),
            FileChangeType::Deleted => write!(f, "Deleted"),
        }
    }
}

#[derive(Debug)]
pub struct FileChange {
    pub r#type: FileChangeType,
    pub file_obj: FileObj,
    pub change: Option<Vec<u8>>,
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

    pub fn from_path(path: &Path) -> error::Result<Self> {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;

        let mut meta_info = String::new();
        archive
            .by_name("meta.info")?
            .read_to_string(&mut meta_info)?;

        let from_str = serde_json::from_str(&meta_info)?;
        Ok(from_str)
    }

    pub fn from_archive<R>(archive: &mut zip::ZipArchive<R>) -> error::Result<Self>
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
    fn from_diff_path(reference_backup: &Path, diffs: &[FileChange]) -> error::Result<Self> {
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
            .map(|change| (change.file_obj.filename.clone(), change.file_obj.clone()))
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
    pub fn from_path(path: &Path) -> error::Result<Self> {
        let timestamp = Utc::now();
        let hash = Some(get_file_hash(path)?);
        let last_modified = std::fs::metadata(path)
            .ok()
            .map(|lm| lm.last_write_time())
            .and_then(|lm| i64::try_from(lm).ok())
            .map(DateTime::from_timestamp_nanos);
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

    fn from_path_change(path: &Path, change: Vec<u8>) -> error::Result<Self> {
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
    out_path.join(format!("{id}_{timestamp}.zip", id = meta_info.id))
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
            // eprintln!("{}", op);
            let mut archive: ZipWriter<BufWriter<File>> =
                ZipWriter::new(BufWriter::new(File::create_new(&op).unwrap()));

            #[allow(clippy::cast_possible_truncation)]
            #[allow(clippy::cast_possible_wrap)]
            let len = root.len() as i32;
            for path in root {
                // eprintln!("{}", path.display());
                let archive_path = crate::file::to_archive_path(path);
                archive
                    .start_file_from_path(
                        archive_path,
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
    excluded_paths: &[&Path],
) -> std::io::Result<PathBuf> {
    if !target_dir.exists() {
        std::fs::create_dir_all(target_dir)?;
    }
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

    let root_fileobj_iter = file::exclude_files(&paths_to_backup, &paths, excluded_paths);

    let meta_info_dirs = root_fileobj_iter.flat_map(
        /* TODO! we might be swallowing all the errors */
        |(root, paths)| -> error::Result<(PathBuf, Vec<FileObj>)> {
            let file_objs: Vec<FileObj> = paths
                .iter()
                .map(|path| FileObj::from_path(path))
                .map(|res| {
                    res.and_then(|file_obj| {
                        file::strip_slice_root_prefixes(root, &[file_obj.filename.clone()])
                            .next()
                            .unwrap_or_else(|| {
                                Err(error::BackupError::from(std::io::Error::new(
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
            .compression_level(Some(COMPRESSION_LEVEL)),
    )?;
    archive.write_all(&serde_json::to_vec_pretty(&meta_info)?)?;
    let t1 = std::time::Instant::now();
    eprintln!("\ntook: {} ms", (t1 - t0).as_millis());
    Ok(out_path)
}

pub fn get_diffs(archive_path: &Path) -> error::Result<Vec<FileChange>> {
    /* get meta_info from archive  */
    let mut archive = zip::ZipArchive::new(BufReader::new(File::open(archive_path)?))?;
    let meta_info = MetaInfo::from_archive(&mut archive)?;
    let mut changed_dirs = Vec::new();
    for (dir, files) in meta_info.dirs {
        for file in files {
            &file.filename;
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
                        let new_file = File::open(&path)?;
                        let Ok(archive_file) = archive.by_name(
                            to_archive_path(&path)
                                .to_str()
                                .expect("Could not convert path")
                                .replace('\\', "/")
                                .as_str(),
                        ) else {
                            eprintln!(
                                "Found file in index, but not in archive: {}",
                                path.display()
                            );
                            continue;
                        };

                        let change = diff::file_diffs(archive_file, new_file);
                        changed_dirs.push(FileChange::from_path_change(&path, change)?);
                    }
                } else {
                    panic!("{} was deleted before??", file.filename.display())
                }
            } else {
                eprintln!("{} was deleted", path.display());
                changed_dirs.push(FileChange::from_deleted(path.as_path()));
            }
        }
    }
    Ok(changed_dirs)
}

pub fn do_diff_backup(reference_backup: &Path, target_dir: &Path) -> error::Result<PathBuf> {
    if !reference_backup.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("'{}' does not exist.", reference_backup.display()),
        )
        .into());
    }

    let diffs = get_diffs(reference_backup)?;

    let meta_info = MetaInfo::from_diff_path(reference_backup, &diffs)?;
    let mut out_path = make_out_path(target_dir, &meta_info, &chrono::Local::now());
    out_path.set_extension("diff.zip");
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
    diffs: &[FileChange],
) -> std::io::Result<()> {
    for FileChange {
        r#type,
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
        archive.write_all(change.as_ref().unwrap())?;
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
pub fn list_backups(backup_file: &Path) -> error::Result<Vec<PathBuf>> {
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
            eprintln!("{}", path.display());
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
        let path =
            "e:/CodeRepo/py-raschel/a62decf4-90fb-494e-aae3-75518b805390_2024_06_02_01_06_00.zip";
        let meta_info = MetaInfo::from_path(Path::new(path)).unwrap();
        dbg!(meta_info);
    }

    #[rstest]
    fn test_backup_single_dir(#[from(random_temp_dir)] path: &Path) {
        let out_dir = temp_dir().join(format!("raschel-test-{}", uuid::Uuid::new_v4()));
        // run test
        eprintln!("Testing backup in '{}'", path.display());
        eprintln!("====================================================");
        let backup = do_backup(&[path], &out_dir, &[]).unwrap();
        eprintln!("====================================================");

        // Check
        let original_files = collect_files(path).unwrap();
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
        let backup = do_backup(&[path], &out_dir, &[]).unwrap();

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
                    .push(FileChange::from_path_change(file, text.bytes().collect_vec()).unwrap());
            }
        }
        // run diff backup
        let diff_backup = do_diff_backup(&backup, &out_dir).unwrap();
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
