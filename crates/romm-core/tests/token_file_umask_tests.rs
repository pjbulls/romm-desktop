//! The token file is created private, whatever the umask of the process says.
//!
//! This is a test binary of its own, with this one test in it, because the umask belongs to the whole
//! process. Changed inside the library's own test run, it would briefly alter the permissions of every
//! file that the other tests create in parallel with it.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;

use romm_core::config::AppDirs;
use romm_core::token_store::store_token;

/// Sets the umask for as long as it lives, and puts the old one back after.
struct Umask(libc::mode_t);

impl Umask {
    fn set(mask: libc::mode_t) -> Umask {
        // SAFETY: `umask` takes and returns a plain value and cannot fail.
        Umask(unsafe { libc::umask(mask) })
    }
}

impl Drop for Umask {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { libc::umask(self.0) };
    }
}

#[test]
fn the_token_file_is_private_from_the_moment_it_exists() {
    // Even under the most permissive umask the file is never readable by others, not even briefly: it
    // is created 0600 rather than chmod-ed afterwards. (`keychain: false` is the portable mode, where
    // the token is kept in this file by design.)
    let t = tempfile::tempdir().unwrap();
    let dirs = AppDirs { config_dir: t.path().join("config"), data_dir: t.path().join("data"), keychain: false };
    {
        let _open = Umask::set(0o000);
        store_token(&dirs, "rmm_abc").unwrap();
    }
    let file = dirs.token_file();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    // And no temp file is left behind.
    let leftovers: Vec<_> = std::fs::read_dir(&dirs.config_dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers, vec![OsString::from("token")]);
}
