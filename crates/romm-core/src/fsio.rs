use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub fn write_atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Durable)
}

pub fn write_atomic_private(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Private)
}

pub fn write_atomic_cache(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Cache)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Durable,
    Private,
    Cache,
}

pub fn commit(tmp: &Path, dest: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(tmp)?.sync_all()?;
    rename_durable(tmp, dest)
}

pub fn rename_durable(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    sync_parent_dir(to);
    Ok(())
}

pub(crate) fn unique_temp(dest: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = dest.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(format!(".{}-{}.romm-tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    dest.with_file_name(name)
}

fn write_with(dest: &Path, bytes: &[u8], kind: Kind) -> io::Result<()> {
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = unique_temp(dest);
    let written = (|| {
        let mut file = create_temp(&tmp, kind == Kind::Private)?;
        file.write_all(bytes)?;
        if kind != Kind::Cache {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&tmp, dest)
    })();
    match written {
        Ok(()) => {
            if kind != Kind::Cache {
                sync_parent_dir(dest);
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn create_temp(tmp: &Path, private: bool) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    opts.open(tmp)
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn names(dir: &Path) -> Vec<OsString> {
        let mut v: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        v.sort();
        v
    }

    #[test]
    fn two_writers_of_one_file_never_share_a_temp_name() {
        let dest = Path::new("/x/state.json");
        let (a, b) = (unique_temp(dest), unique_temp(dest));
        assert_ne!(a, b);
        assert_eq!(a.parent(), dest.parent(), "the temp file sits beside the destination so the rename is atomic");
        assert!(a.to_string_lossy().ends_with(".romm-tmp"));
    }

    #[test]
    fn write_atomic_replaces_the_file_and_leaves_no_temp_behind() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("d/state.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(names(p.parent().unwrap()), vec![OsString::from("state.json")]);
    }

    #[cfg(unix)]
    #[test]
    fn syncing_the_folder_of_a_bare_file_name_means_the_current_one_and_cannot_fail_the_caller() {
        sync_parent_dir(Path::new("x.json"));
        sync_parent_dir(Path::new("/definitely/not/a/folder/x.json"));
    }

    #[test]
    fn a_failed_write_does_not_leave_its_temp_file_either() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("a_dir");
        fs::create_dir(&dest).unwrap();
        assert!(write_atomic(&dest, b"x").is_err());
        assert!(write_atomic_private(&dest, b"x").is_err());
        assert_eq!(names(t.path()), vec![OsString::from("a_dir")]);
    }

    #[cfg(unix)]
    #[test]
    fn the_private_variant_is_readable_by_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("token");
        write_atomic_private(&p, b"rmm_secret").unwrap();
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o077, 0, "no access for group or others");
        assert_eq!(fs::read(&p).unwrap(), b"rmm_secret");
        write_atomic_private(&p, b"rmm_other").unwrap();
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(names(t.path()), vec![OsString::from("token")]);
    }

    #[test]
    fn a_cache_entry_is_replaced_whole_and_leaves_no_temp_behind() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("covers/7-abc.jpg");
        write_atomic_cache(&p, b"one").unwrap();
        write_atomic_cache(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(names(p.parent().unwrap()), vec![OsString::from("7-abc.jpg")]);
        let dir = t.path().join("a_dir");
        fs::create_dir(&dir).unwrap();
        assert!(write_atomic_cache(&dir, b"x").is_err());
        assert_eq!(names(t.path()), vec![OsString::from("a_dir"), OsString::from("covers")]);
    }

    #[test]
    fn commit_moves_a_finished_temp_file_over_the_destination() {
        let t = tempfile::tempdir().unwrap();
        let (tmp, dest) = (t.path().join("save.state.romm-dl"), t.path().join("save.state"));
        fs::write(&dest, b"old").unwrap();
        fs::write(&tmp, b"new").unwrap();
        commit(&tmp, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(names(t.path()), vec![OsString::from("save.state")]);
    }

    #[test]
    fn commit_of_a_temp_file_that_is_not_there_is_an_error_and_leaves_the_destination_alone() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("keep");
        fs::write(&dest, b"old").unwrap();
        assert!(commit(&t.path().join("missing"), &dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"old");
    }
}
