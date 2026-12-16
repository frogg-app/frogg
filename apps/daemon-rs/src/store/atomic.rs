//! Port of `packages/server/src/server/atomic-file.ts`: write a sibling temp file,
//! rename over the target, and remove the temp file if anything fails. The temp
//! name follows the TS pattern so a crash leaves files either daemon recognises.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_path_for(path: &Path) -> PathBuf {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    dir.join(format!(
        ".{name}.{}.{millis}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ))
}

pub fn write_file_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = temp_path_for(path);
    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// `JSON.stringify(value, null, 2)`: two-space indent, no trailing newline.
pub fn to_json_pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).expect("a Value always serializes")
}

pub fn write_json_atomic(path: &Path, value: &serde_json::Value) -> std::io::Result<()> {
    write_file_atomic(path, to_json_pretty(value).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-atomic-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_creates_parents_and_leaves_no_temp_files() {
        let dir = tempdir();
        let target = dir.join("a/b/record.json");
        write_json_atomic(&target, &serde_json::json!({"b": 1, "a": [1, 2]})).unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2\n  ]\n}"
        );
        write_file_atomic(&target, b"replaced").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"replaced");
        let leftovers: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_rename_removes_the_temp_file() {
        let dir = tempdir();
        // Renaming a file over a non-empty directory fails on every platform.
        let target = dir.join("occupied");
        std::fs::create_dir_all(target.join("child")).unwrap();
        assert!(write_file_atomic(&target, b"x").is_err());
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["occupied".to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn temp_names_match_the_ts_pattern() {
        let name = temp_path_for(Path::new("/x/agent.json"))
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with(&format!(".agent.json.{}.", std::process::id())));
        assert!(name.ends_with(".tmp"));
    }
}
