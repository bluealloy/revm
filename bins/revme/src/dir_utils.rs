use std::path::{Path, PathBuf};
use walkdir::{DirEntry, WalkDir};

/// Find all JSON test files in the given path.
/// If path is a file, returns it in a vector.
/// If path is a directory, recursively finds all .json files.
pub fn find_all_json_tests(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        WalkDir::new(path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension() == Some("json".as_ref()))
            .filter(|e| e.file_type().is_file() || (e.path_is_symlink() && e.path().is_file()))
            .map(DirEntry::into_path)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descends_into_json_directories_without_returning_them_as_tests() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/discovery");
        let fixture = root.join("suite.json").join("case.json");

        assert_eq!(find_all_json_tests(&root), std::slice::from_ref(&fixture));
        assert_eq!(find_all_json_tests(&fixture), [fixture]);
    }
}
