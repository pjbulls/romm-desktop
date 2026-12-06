//! Replacing a file so that a crash, a full disk or a second writer can't leave half of one behind.
//!
//! Every file this app replaces in place goes through here: `state.json`, `config.toml`, the token
//! file, the saves it restores, the emulator settings it patches, and (by `rename_durable`) what a
//! download was written to first. There used to be a separate copy of this for each of them, and only
//! one of the copies asked the disk to keep what it had been given (`fsync`), so after a power cut the
//! rename could survive without the bytes it was meant to put in place.
//!
//! The order is the point:
//!
//! 1. write the new contents to a temp file beside the destination (same directory, so the rename
//!    can't cross file systems),
//! 2. `fsync` the temp file, so its bytes are on the disk before the name points at them,
//! 3. rename it over the destination, which readers see either as the old file or as the new one,
//! 4. `fsync` the directory, so the rename itself survives (Unix; Windows has no equivalent in the
//!    standard library, and a directory can't be opened there the same way).
//!
//! A cache is the exception (`write_atomic_cache`): steps 2 and 4 are left out, since what it holds can be
//! fetched again and is checked when it is read, and a flush for each of hundreds of cover images would
//! cost more than the images are worth.
//!
//! A failure in 1 to 3 is an error, and the temp file is removed. A failure in 4 is not: by then the new
//! file is in place and visible, so reporting the write as failed would only make a caller redo or
//! undo something that worked, and some file systems refuse to sync a directory at all.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `bytes` to `dest`, replacing what is there, all or nothing. Creates `dest`'s folder.
///
/// The temp file's name is the writer's own (process and counter), not one fixed name per destination:
/// the desktop app and the CLI both rewrite `state.json` and `config.toml`, and with a shared temp name
/// the second writer truncated the very file the first one had just renamed into place.
pub fn write_atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Durable)
}

/// `write_atomic` for a secret: the temp file is created readable by its owner alone (0600 on Unix)
/// from the start. Writing the file with the default mode and tightening it afterwards leaves it
/// readable to other users for a moment. On Windows the file keeps the ACL it inherits from the
/// user's profile folder, which only the user, administrators and the system can read.
pub fn write_atomic_private(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Private)
}

/// `write_atomic` for a file that is only a copy of something that can be fetched again, and that is
/// checked when it is read (a cover in the image cache): replaced whole or not at all, so a reader never
/// sees half an image, but not flushed to disk, so after a power cut it may be missing or empty, which
/// is what that check is for. Not for anything that would be lost.
pub fn write_atomic_cache(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(dest, bytes, Kind::Cache)
}

/// What a write promises beyond being all or nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Flushed to disk, before and after the rename.
    Durable,
    /// `Durable`, and readable by its owner alone from the moment it exists.
    Private,
    /// Neither: see `write_atomic_cache`.
    Cache,
}

/// Puts a finished temp file, one the caller wrote beside `dest` (a download, say), in place of `dest`,
/// with the same guarantees as `write_atomic`: its contents are flushed to disk first, then it is
/// renamed, then the directory is. The temp file is the caller's, so a failure leaves it where it is.
pub fn commit(tmp: &Path, dest: &Path) -> io::Result<()> {
    // Write access, though nothing is written: Windows refuses to flush a handle opened read-only.
    OpenOptions::new().write(true).open(tmp)?.sync_all()?;
    rename_durable(tmp, dest)
}

/// `rename`, then make the rename itself durable. For a file whose contents are already on disk (a
/// download that was `sync_all`-ed as it finished); `commit` is for one that is not.
pub fn rename_durable(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    sync_parent_dir(to);
    Ok(())
}

/// A name for a temp file beside `dest` that no other writer, in this process or another, will pick.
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
    // `create_new`: a name nobody else can have picked, so finding one there is a bug to report.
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

/// Asks the disk to keep the directory entry that a rename just made. Best effort, see the module notes.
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
        // `parent()` of "x.json" is "", which is not a folder that can be opened. Nothing to assert but
        // that it neither panics nor reports anything: a directory sync is best effort.
        sync_parent_dir(Path::new("x.json"));
        sync_parent_dir(Path::new("/definitely/not/a/folder/x.json"));
    }

    #[test]
    fn a_failed_write_does_not_leave_its_temp_file_either() {
        let t = tempfile::tempdir().unwrap();
        // The destination is a directory, so the rename fails after the temp file was written.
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
        // Replacing it keeps it private: the new file is made the same way, not copied from a default one.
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
        // A failed write cleans up like the others.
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
