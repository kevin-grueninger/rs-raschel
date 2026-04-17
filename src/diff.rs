use std::io::Read;

use similar::udiff::unified_diff;

use crate::error::BackupError;
pub fn file_diffs_str<R1, R2>(mut reader1: R1, mut reader2: R2) -> crate::error::Result<String>
where
    R1: Read,
    R2: Read,
{
    let mut text1 = String::new();
    let mut text2 = String::new();

    reader1
        .read_to_string(&mut text1)
        .map_err(BackupError::FileRead)?;
    reader2
        .read_to_string(&mut text2)
        .map_err(BackupError::FileRead)?;

    Ok(unified_diff(
        similar::Algorithm::Myers,
        &text2,
        &text1,
        10,
        None,
    ))
}
