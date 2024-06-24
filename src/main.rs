use std::path::Path;

pub mod backup;

struct Command {}

fn main() {

        backup::do_backup(&[Path::new("C:/Users/kevin/Documents")], Path::new("./"), None).unwrap();

}
