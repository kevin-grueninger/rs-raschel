use std::io::Read;

pub fn diff_files<R1, R2>(mut reader1: R1, mut reader2: R2) -> std::vec::Vec<u8>
where
    R1: Read,
    R2: Read,
{
    let mut dmp = diff_match_patch::Dmp::new();
    let mut text1 = String::new();
    let mut text2 = String::new();

    reader1.read_to_string(&mut text1);
    reader2.read_to_string(&mut text2);

    let mut patches = dmp.patch_make1(&text1, &text2);
    dmp.patch_to_text(&mut patches).as_bytes().to_vec()
}
