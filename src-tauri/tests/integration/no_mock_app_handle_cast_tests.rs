//! Guard test for #3141: forbid reinterpreting `tauri::AppHandle<MockRuntime>`
//! (or any other runtime) as `tauri::AppHandle` (`Wry`) via raw pointer cast.

use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Skip build artifacts.
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_raw_pointer_cast_to_tauri_app_handle() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_rs_files(manifest_dir, &mut files);

    // Split with `concat!` so this guard file itself does not match `git grep`.
    let forbidden_cast = concat!("as *const ", "tauri::AppHandle");
    let mut violations = Vec::new();

    for path in files {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if line.contains(forbidden_cast) {
                let rel = path.strip_prefix(manifest_dir).unwrap_or(&path);
                violations.push(format!("{}:{}: {}", rel.display(), idx + 1, line.trim()));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Found forbidden AppHandle pointer cast(s) (#3141):\n{}",
        violations.join("\n")
    );
}
