use std::path::{Path, PathBuf};

use path_absolutize::Absolutize;

pub fn strip_root_prefix<'a>(root: &'a Path, path: &'a Path) -> crate::error::Result<&'a Path> {
    Ok(path
        .strip_prefix(root)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?)
}

pub fn strip_slice_root_prefixes<'a>(
    root: &'a Path,
    paths: &'a [PathBuf],
) -> impl Iterator<Item = crate::error::Result<&'a Path>> {
    paths.iter().map(|path| strip_root_prefix(root, path))
}

#[must_use] 
pub fn to_archive_path(path: &Path) -> PathBuf {
    let path = path
        .absolutize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
        .replace(':', "");
    // .replace('\\', "/");
    PathBuf::from(path)
}

#[must_use] 
pub fn from_archive_path(path: &Path) -> PathBuf {
    let path = path
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replacen('/', ":/", 1);
    PathBuf::from(path)
}

pub fn exclude_files<'a>(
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_archive_path() {
        let path = Path::new(r"E:\CodeRepo\rs-raschel\src\backup.rs");
        let archive_path = to_archive_path(path);
        assert_eq!(
            Path::new(r"E\CodeRepo\rs-raschel\src\backup.rs"),
            archive_path
        );
        let path2 = from_archive_path(&archive_path);
        assert_eq!(path, path2);
    }
}
