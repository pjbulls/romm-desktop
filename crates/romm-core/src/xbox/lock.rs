use std::fs::{File, OpenOptions};
#[cfg(windows)]
use std::io;
use std::path::Path;

use super::{XboxError, XboxResult};

fn in_use_error(path: &Path, how: &str) -> XboxError {
    XboxError::Fatx(format!("the disk image {} is open in another program: {how}", path.display()))
}

#[cfg(target_os = "linux")]
mod sys {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    const WRITE_PERMISSION: i64 = 100 + 1;
    const HELD_BY_A_WRITER: [i64; 5] = [100, 101, 103, 201, 203];

    fn flock(kind: libc::c_int, byte: i64) -> libc::flock {
        let mut fl: libc::flock = unsafe { std::mem::zeroed() };
        fl.l_type = kind as _;
        fl.l_whence = libc::SEEK_SET as _;
        fl.l_start = byte as _;
        fl.l_len = 1;
        fl.l_pid = 0; // open-file-description locks require 0
        fl
    }

    pub fn another_writer(f: &File) -> io::Result<bool> {
        let mut fl = flock(libc::F_WRLCK, WRITE_PERMISSION);
        let r = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_OFD_GETLK, &mut fl) };
        if r == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(fl.l_type as libc::c_int != libc::F_UNLCK)
    }

    const SETTLE_ASKS: u32 = 12;
    const SETTLE_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);

    pub fn another_writer_settled(f: &File) -> io::Result<bool> {
        for ask in 1..=SETTLE_ASKS {
            if !another_writer(f)? {
                return Ok(false);
            }
            if ask < SETTLE_ASKS {
                std::thread::sleep(SETTLE_PAUSE);
            }
        }
        Ok(true)
    }

    pub fn hold(f: &File) -> io::Result<bool> {
        for byte in HELD_BY_A_WRITER {
            let fl = flock(libc::F_RDLCK, byte);
            let r = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_OFD_SETLK, &fl) };
            if r == -1 {
                let e = io::Error::last_os_error();
                return match e.raw_os_error() {
                    Some(libc::EAGAIN) | Some(libc::EACCES) => Ok(false),
                    _ => Ok(true),
                };
            }
        }
        Ok(true)
    }
}

#[cfg(windows)]
fn sharing_violation(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(33))
}

pub fn in_use(path: &Path) -> Option<String> {
    in_use_here(path)
}

#[cfg(target_os = "linux")]
fn in_use_here(path: &Path) -> Option<String> {
    let f = File::open(path).ok()?;
    match sys::another_writer_settled(&f) {
        Ok(true) => Some("another program has it open".into()),
        _ => None,
    }
}

#[cfg(windows)]
fn in_use_here(path: &Path) -> Option<String> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Err(e) if sharing_violation(&e) => Some("another program has it open".into()),
        _ => None,
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn in_use_here(_path: &Path) -> Option<String> {
    None
}

pub fn open_exclusive(path: &Path) -> XboxResult<File> {
    open_exclusive_here(path)
}

#[cfg(windows)]
fn open_exclusive_here(path: &Path) -> XboxResult<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new().read(true).write(true).share_mode(1).open(path).map_err(|e| {
        if sharing_violation(&e) {
            in_use_error(path, "close it and try again")
        } else {
            e.into()
        }
    })
}

#[cfg(target_os = "linux")]
fn open_exclusive_here(path: &Path) -> XboxResult<File> {
    let f = OpenOptions::new().read(true).write(true).open(path)?;
    if sys::another_writer_settled(&f).unwrap_or(false) || !sys::hold(&f).map_err(XboxError::Io)? {
        return Err(in_use_error(path, "close it and try again"));
    }
    Ok(f)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn open_exclusive_here(path: &Path) -> XboxResult<File> {
    Ok(OpenOptions::new().read(true).write(true).open(path)?)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn image() -> (tempfile::TempDir, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("hdd.qcow2");
        std::fs::write(&p, vec![0u8; 4096]).unwrap();
        (t, p)
    }

    #[test]
    fn an_image_just_let_go_of_is_not_in_use_because_a_child_is_still_forking() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        let (_dir, path) = image();
        let held = open_exclusive(&path).expect("nobody has it");

        let (mut told, tell) = std::io::pipe().unwrap();
        let tell_fd = tell.as_raw_fd();
        let spawner = std::thread::spawn(move || {
            let _keep_the_pipe_open = tell;
            let mut child = std::process::Command::new("true");
            unsafe {
                child.pre_exec(move || {
                    libc::write(tell_fd, b"x".as_ptr().cast(), 1);
                    libc::usleep(40_000);
                    Ok(())
                });
            }
            child.status().unwrap();
        });

        told.read_exact(&mut [0u8]).unwrap(); // the child exists, has a copy of `held`, and has not exec'd
        drop(held); // this side has let go; the child's copy has not
        let next = open_exclusive(&path);
        spawner.join().unwrap();

        let next = next.map(drop);
        assert!(next.is_ok(), "an image nobody has open was refused because a child was mid-spawn: {next:?}");
        assert!(in_use(&path).is_none());
    }

    #[test]
    fn an_image_somebody_really_holds_is_still_in_use_and_still_refused() {
        let (_dir, path) = image();
        let holder = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        assert!(sys::hold(&holder).unwrap(), "the holder takes the locks a read-write QEMU takes");

        let started = Instant::now();
        assert!(in_use(&path).is_some(), "a real holder is noticed");
        let err = open_exclusive(&path).expect_err("a real holder is refused").to_string();
        assert!(err.contains("open in another program"), "{err}");
        assert!(started.elapsed() >= Duration::from_millis(100), "answered at once: {:?}", started.elapsed());

        drop(holder);
        assert!(in_use(&path).is_none(), "and once it lets go, it is free again");
        drop(open_exclusive(&path).expect("free again"));
    }
}
