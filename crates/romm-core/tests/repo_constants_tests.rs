//! Facts that the repository states in more than one file, kept equal by reading the files.
//!
//! (The required token scopes are checked in `login_tests.rs`, next to the code that uses them.)

use std::path::PathBuf;

fn repo(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(file)
}

fn json(file: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(repo(file)).unwrap_or_else(|e| panic!("{file}: {e}"))).unwrap_or_else(|e| panic!("{file}: {e}"))
}

/// The version of the program is `[workspace.package]` in the root `Cargo.toml`, and nowhere else is it
/// written down: Tauri falls back to it when `tauri.conf.json` has none (the installer's name and
/// version follow it), and the UI package has no use for one. Three copies had to be bumped together,
/// and nothing said so. A copy that is there must be the same, so one that is added again can't differ.
#[test]
fn the_version_is_written_once_and_any_other_copy_is_the_same() {
    let manifest: toml::Value = toml::from_str(&std::fs::read_to_string(repo("Cargo.toml")).unwrap()).unwrap();
    let version = manifest["workspace"]["package"]["version"].as_str().expect("[workspace.package] version").to_string();

    for file in ["app/src-tauri/tauri.conf.json", "app/package.json"] {
        if let Some(v) = json(file).get("version") {
            assert_eq!(v.as_str(), Some(version.as_str()), "{file} has its own version, which differs from the workspace's; delete it (it falls back to Cargo.toml) or keep it equal");
        }
    }
    let lock = json("app/package-lock.json");
    for v in [lock.get("version"), lock["packages"][""].get("version")].into_iter().flatten() {
        assert_eq!(v.as_str(), Some(version.as_str()), "app/package-lock.json names a different version of the UI package");
    }
    // Every crate in the workspace takes it from there too.
    for krate in ["crates/romm-core", "crates/romm-cli", "app/src-tauri"] {
        let m: toml::Value = toml::from_str(&std::fs::read_to_string(repo(&format!("{krate}/Cargo.toml"))).unwrap()).unwrap();
        assert_eq!(m["package"]["version"]["workspace"].as_bool(), Some(true), "{krate} sets its own version instead of `version.workspace = true`");
    }
}
