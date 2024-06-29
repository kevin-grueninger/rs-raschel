use std::path::Path;

pub mod backup;
mod error;
mod diff;
mod file;

struct Command {}

fn main() {

        backup::do_backup(&[Path::new("C:/Users/kevin/Documents")], Path::new("./"), None).unwrap();

}
