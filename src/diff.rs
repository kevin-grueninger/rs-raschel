use std::io::Read;

use similar::{algorithms::lcs::diff, udiff::unified_diff};

pub fn file_diffs<R1, R2>(mut reader1: R1, mut reader2: R2) -> std::vec::Vec<u8>
where
    R1: Read,
    R2: Read,
{
    let mut text1 = String::new();
    let mut text2 = String::new();

    reader1.read_to_string(&mut text1).unwrap(); // TODO: handle error
    reader2.read_to_string(&mut text2).unwrap(); // TODO: handle error

    unified_diff(similar::Algorithm::Patience, &text1, &text2, 10, None)
        .bytes()
        .collect()
}
