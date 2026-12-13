//! Isolated copy for selecting a second backend without editing the release.
use std::{fs, path::Path};

pub fn copy_bundle(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        let destination = to.join(file.file_name());
        if file.file_type().unwrap().is_dir() {
            copy_bundle(&file.path(), &destination);
        } else {
            fs::copy(file.path(), destination).unwrap();
        }
    }
}
