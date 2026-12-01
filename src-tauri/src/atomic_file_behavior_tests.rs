use std::fs;
use std::path::{Path, PathBuf};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "onespace-atomic-write-{}-{}",
            prefix,
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_tmp_sibling(dest: &Path) -> bool {
    let Some(parent) = dest.parent() else {
        return false;
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .contains(".tmp")
    })
}

#[test]
fn atomic_write_string_creates_missing_parents_and_overwrites() {
    let guard = TempDirGuard::new("parents");
    let dest = guard.path().join("nested/deep/file.txt");

    crate::atomic_write_string(&dest, "first").expect("first write should succeed");
    assert_eq!(fs::read_to_string(&dest).expect("read first"), "first");

    crate::atomic_write_string(&dest, "second").expect("second write should succeed");
    assert_eq!(fs::read_to_string(&dest).expect("read second"), "second");
}

#[test]
fn atomic_write_string_leaves_no_tmp_sibling_after_success() {
    let guard = TempDirGuard::new("no-tmp");
    let dest = guard.path().join("data.txt");

    crate::atomic_write_string(&dest, "hello").expect("write should succeed");
    assert_eq!(fs::read_to_string(&dest).expect("read"), "hello");
    assert!(
        !has_tmp_sibling(&dest),
        "no sibling entry whose name contains .tmp should remain next to destination"
    );
}

#[test]
fn atomic_write_string_failure_on_directory_cleans_tmp() {
    let guard = TempDirGuard::new("dir-failure");
    let dest = guard.path().join("target-dir");
    fs::create_dir_all(&dest).expect("create destination directory");

    let result = crate::atomic_write_string(&dest, "content");
    assert!(
        result.is_err(),
        "writing to an existing directory destination should return Err, got: {result:?}"
    );
    assert!(
        !has_tmp_sibling(&dest),
        "no sibling entry whose name contains .tmp should remain after failure"
    );
}
