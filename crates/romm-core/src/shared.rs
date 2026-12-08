use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

pub const LOCK_WAIT: Duration = Duration::from_secs(5);

const LOCK_POLL: Duration = Duration::from_millis(5);

pub struct FileLock {
    _file: File,
}

impl FileLock {
    pub fn acquire(target: &Path, wait: Duration) -> Option<FileLock> {
        let mut name = target.file_name()?.to_os_string();
        name.push(".lock");
        lock_file(&target.with_file_name(name), wait).map(|_file| FileLock { _file })
    }
}

pub fn lock_file(path: &Path, wait: Duration) -> Option<File> {
    let (file, give_up) = open_lock_file(path, wait)?;
    loop {
        match attempt(&file, give_up) {
            LockAttempt::Held => return Some(file),
            LockAttempt::Retry => std::thread::sleep(LOCK_POLL),
            LockAttempt::GiveUp => return None,
        }
    }
}

pub async fn lock_file_async(path: &Path, wait: Duration) -> Option<File> {
    let (file, give_up) = open_lock_file(path, wait)?;
    loop {
        match attempt(&file, give_up) {
            LockAttempt::Held => return Some(file),
            LockAttempt::Retry => tokio::time::sleep(LOCK_POLL).await,
            LockAttempt::GiveUp => return None,
        }
    }
}

enum LockAttempt {
    Held,
    Retry,
    GiveUp,
}

fn open_lock_file(path: &Path, wait: Duration) -> Option<(File, Instant)> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(path).ok()?;
    Some((file, Instant::now() + wait))
}

fn attempt(file: &File, give_up: Instant) -> LockAttempt {
    match file.try_lock() {
        Ok(()) => LockAttempt::Held,
        Err(std::fs::TryLockError::WouldBlock) if Instant::now() < give_up => LockAttempt::Retry,
        Err(_) => LockAttempt::GiveUp,
    }
}

pub fn merge3(base: &Value, mine: &Value, theirs: &Value) -> Value {
    let (Some(m), Some(t)) = (mine.as_object(), theirs.as_object()) else { return mine.clone() };
    let empty = Map::new();
    let b = base.as_object().unwrap_or(&empty);
    let mut out = Map::new();
    for key in keys(&[b, m, t]) {
        let (bv, mv, tv) = (b.get(key), m.get(key), t.get(key));
        let merged = match (mv, tv) {
            (Some(Value::Object(mt)), Some(Value::Object(tt))) => {
                let bt = bv.and_then(Value::as_object).unwrap_or(&empty);
                let mut table = Map::new();
                for entry in keys(&[bt, mt, tt]) {
                    if let Some(v) = pick(bt.get(entry), mt.get(entry), tt.get(entry)) {
                        table.insert(entry.clone(), v.clone());
                    }
                }
                Some(Value::Object(table))
            }
            _ => pick(bv, mv, tv).cloned(),
        };
        if let Some(v) = merged {
            out.insert(key.clone(), v);
        }
    }
    Value::Object(out)
}

fn pick<'a>(base: Option<&'a Value>, mine: Option<&'a Value>, theirs: Option<&'a Value>) -> Option<&'a Value> {
    if mine == base {
        theirs
    } else {
        mine
    }
}

fn keys<'a>(maps: &[&'a Map<String, Value>]) -> BTreeSet<&'a String> {
    maps.iter().flat_map(|m| m.keys()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_the_other_program_changed_and_this_one_did_not_is_kept() {
        let base = json!({"roms": {"1": "a"}, "saves": {"1:x": {"h": "1"}}});
        let mine = base.clone();
        let theirs = json!({"roms": {"1": "a", "2": "b"}, "saves": {"1:x": {"h": "2"}}});
        assert_eq!(merge3(&base, &mine, &theirs), theirs);
    }

    #[test]
    fn what_this_program_changed_and_the_other_did_not_is_kept() {
        let base = json!({"roms": {"1": "a"}});
        let mine = json!({"roms": {"1": "a", "2": "b"}});
        assert_eq!(merge3(&base, &mine, &base), mine);
    }

    #[test]
    fn changes_to_different_records_of_one_table_both_survive() {
        let base = json!({"roms": {"1": "a"}, "saves": {"1:x": {"h": "1"}, "2:x": {"h": "1"}}});
        let mine = json!({"roms": {"1": "a"}, "saves": {"1:x": {"h": "mine"}, "2:x": {"h": "1"}}});
        let theirs = json!({"roms": {"1": "a", "9": "new"}, "saves": {"1:x": {"h": "1"}, "2:x": {"h": "theirs"}}});
        let merged = merge3(&base, &mine, &theirs);
        assert_eq!(merged["saves"]["1:x"]["h"], "mine");
        assert_eq!(merged["saves"]["2:x"]["h"], "theirs");
        assert_eq!(merged["roms"]["9"], "new", "an install made by the other program is not lost");
    }

    #[test]
    fn a_record_both_changed_is_this_programs_whole_and_never_a_mix() {
        let base = json!({"saves": {"1:x": {"hash": "0", "at": "0"}}});
        let mine = json!({"saves": {"1:x": {"hash": "mine", "at": "0"}}});
        let theirs = json!({"saves": {"1:x": {"hash": "0", "at": "theirs"}}});
        assert_eq!(merge3(&base, &mine, &theirs)["saves"]["1:x"], json!({"hash": "mine", "at": "0"}));
    }

    #[test]
    fn a_deletion_by_either_program_holds_unless_the_other_changed_that_record() {
        let base = json!({"roms": {"1": "a", "2": "b", "3": "c"}});
        let mine = json!({"roms": {"2": "b"}});
        let theirs = json!({"roms": {"1": "a", "2": "b", "3": "changed"}});
        let merged = merge3(&base, &mine, &theirs);
        assert_eq!(merged["roms"], json!({"2": "b"}), "a deletion is this program's change like any other");
        let mine = base.clone();
        let theirs = json!({"roms": {"1": "a", "3": "c"}});
        assert_eq!(merge3(&base, &mine, &theirs)["roms"], json!({"1": "a", "3": "c"}));
    }

    #[test]
    fn scalar_fields_and_a_missing_base_are_handled() {
        let mine = json!({"server_url": "http://a", "device_id": null});
        let theirs = json!({"server_url": "http://b", "device_id": "dev"});
        let merged = merge3(&Value::Null, &mine, &theirs);
        assert_eq!(merged["server_url"], "http://a");
        let merged = merge3(&json!({"server_url": "http://b"}), &json!({"server_url": "http://b"}), &theirs);
        assert_eq!(merged["server_url"], "http://b");
        assert_eq!(merged["device_id"], "dev");
    }

    #[test]
    fn a_table_that_is_new_to_one_side_is_merged_as_a_whole() {
        let merged = merge3(&json!({}), &json!({"saves": {"1:x": 1}}), &json!({"saves": {"2:x": 2}}));
        assert_eq!(merged["saves"], json!({"1:x": 1, "2:x": 2}));
    }

    #[test]
    fn a_damaged_document_leaves_this_programs_copy_as_it_is() {
        let mine = json!({"a": 1});
        assert_eq!(merge3(&json!({}), &mine, &json!("garbage")), mine);
        assert_eq!(merge3(&json!({}), &json!([1]), &json!({"a": 1})), json!([1]));
    }

    #[test]
    fn the_lock_is_exclusive_and_is_released_on_drop() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("sub/state.json");
        let first = FileLock::acquire(&target, Duration::from_secs(1)).expect("the first lock is free");
        let started = Instant::now();
        assert!(FileLock::acquire(&target, Duration::from_millis(60)).is_none(), "held: the second waits and gives up");
        assert!(started.elapsed() >= Duration::from_millis(50));
        drop(first);
        assert!(FileLock::acquire(&target, Duration::from_millis(60)).is_some(), "free again once dropped");
    }

    #[test]
    fn a_lock_that_is_let_go_of_while_waiting_is_taken() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("api.lock");
        let first = lock_file(&path, Duration::from_secs(1)).expect("free");
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(first);
        });
        assert!(lock_file(&path, Duration::from_secs(5)).is_some(), "the wait ends when the holder lets go, not at the deadline");
        holder.join().unwrap();
    }

    #[tokio::test]
    async fn the_async_wait_follows_the_same_rules_as_the_blocking_one() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("deeper/api.lock");
        let first = lock_file_async(&path, Duration::from_secs(1)).await.expect("free, and its folder is made");
        let started = Instant::now();
        assert!(lock_file_async(&path, Duration::from_millis(60)).await.is_none(), "held: it waits and gives up");
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(lock_file(&path, Duration::from_millis(20)).is_none());
        let waiting = tokio::spawn({
            let path = path.clone();
            async move { lock_file_async(&path, Duration::from_secs(5)).await.is_some() }
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        drop(first);
        assert!(waiting.await.unwrap(), "taken once the holder lets go");
    }

    #[test]
    fn a_lock_file_that_cannot_be_made_is_no_lock_and_not_a_hang() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a_dir");
        std::fs::create_dir(&path).unwrap();
        let started = Instant::now();
        assert!(lock_file(&path, Duration::from_secs(5)).is_none());
        assert!(started.elapsed() < Duration::from_secs(1), "it gives up at once rather than waiting out the deadline");
    }
}
