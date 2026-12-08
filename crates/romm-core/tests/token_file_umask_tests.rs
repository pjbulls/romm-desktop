#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;

use romm_core::config::AppDirs;
use romm_core::token_store::store_token;

struct Umask(libc::mode_t);

impl Umask {
    fn set(mask: libc::mode_t) -> Umask {
        Umask(unsafe { libc::umask(mask) })
    }
}

impl Drop for Umask {
    fn drop(&mut self) {
        unsafe { libc::umask(self.0) };
    }
}

#[test]
fn the_token_file_is_private_from_the_moment_it_exists() {
    let t = tempfile::tempdir().unwrap();
    let dirs = AppDirs { config_dir: t.path().join("config"), data_dir: t.path().join("data"), keychain: false };
    {
        let _open = Umask::set(0o000);
        store_token(&dirs, "rmm_abc").unwrap();
    }
    let file = dirs.token_file();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let leftovers: Vec<_> = std::fs::read_dir(&dirs.config_dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers, vec![OsString::from("token")]);
}
