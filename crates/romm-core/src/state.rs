use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fsio::write_atomic;
use crate::saves;
use crate::shared::{merge3, FileLock, LOCK_WAIT};
use crate::unit::Identity;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalRom {
    pub rom_id: i64,
    pub name: String,
    pub platform_slug: String,
    pub path: PathBuf,
    #[serde(default)]
    pub root: Option<PathBuf>,
    pub launch_path: PathBuf,
    pub stem: String,
    #[serde(default)]
    pub cover_path: Option<String>,
    #[serde(default)]
    pub identity: Option<Identity>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveRecord {
    #[serde(default)]
    pub last_hash: Option<String>,
    #[serde(default)]
    pub server_save_id: Option<i64>,
    #[serde(default)]
    pub server_updated_at: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub hardcore: bool,
    #[serde(default)]
    pub pending_hardcore: bool,
    /// The save was written here but RomM has not been told yet.
    #[serde(default)]
    pub unconfirmed: bool,
}

impl SaveRecord {
    pub fn mark_synced(&mut self, hash: &str, save_id: Option<i64>, server_updated_at: Option<String>) {
        self.last_hash = Some(hash.to_string());
        if save_id.is_some() {
            self.server_save_id = save_id;
        }
        self.server_updated_at = server_updated_at.or_else(|| Some(saves::iso(SystemTime::now())));
        self.dirty = false;
        self.pending_hardcore = false;
        self.unconfirmed = false;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StateRecord {
    pub server_id: Option<i64>,
    pub local_hash: String,
    pub server_updated_at: String,
    pub server_size: u64,
    #[serde(default)]
    pub server_hash: String,
    #[serde(default)]
    pub local_size: u64,
    #[serde(default)]
    pub local_mtime_ns: u128,
    /// The folder the synced state was in here.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub server: Option<String>,
    #[serde(default)]
    pub roms: BTreeMap<i64, LocalRom>,
    #[serde(default)]
    pub saves: BTreeMap<String, SaveRecord>,
    #[serde(default)]
    pub states: BTreeMap<String, StateRecord>,
    /// Argosy's states that have been looked at, by the slot's state key.
    #[serde(default)]
    pub incoming_states: BTreeMap<String, IncomingState>,
    #[serde(default)]
    pub state_names: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub sigil: BTreeMap<String, String>,
    #[serde(default)]
    pub sigil_unowned: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub channels: BTreeMap<String, ChannelRecord>,
    #[serde(skip)]
    base: Option<serde_json::Value>,
}

pub struct Fork {
    pub state: State,
    started_from: serde_json::Value,
}

fn keep_copy(state: &State, server: &str, dir: &Path) -> std::io::Result<PathBuf> {
    let server: String = server.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).take(60).collect();
    let path = dir.join(format!("state-{server}-{}.json", saves::stamp()));
    write_atomic(&path, &serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
    Ok(path)
}

pub fn save_key(rom_id: i64, emulator: &str) -> String {
    format!("{rom_id}:{emulator}")
}

pub const DEFAULT_CHANNEL: &str = "default";

pub fn channel_key(rom_id: i64) -> String {
    format!("{rom_id}:{DEFAULT_CHANNEL}")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IncomingState {
    /// Which server state it was.
    pub source: String,
    pub written: String,
    /// The hash of the copy put in the slot, or empty if none was.
    #[serde(default)]
    pub local_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelRecord {
    pub channel_id: String,
    pub rom_file_id: i64,
    #[serde(default)]
    pub held_snapshot_id: Option<i64>,
    #[serde(default)]
    pub held_content_hash: Option<String>,
    #[serde(default)]
    pub held_identity_hash: Option<String>,
    #[serde(default)]
    pub held_hardcore: bool,
    #[serde(default)]
    pub pending_hardcore: bool,
    /// Where the held save lives, for a save folder the emulator's settings moved. What was held in one folder
    /// says nothing about the save in another.
    #[serde(default)]
    pub location: Option<String>,
    /// The RetroArch save folder the held save was read from. RetroArch can keep one per core, so a save found in
    /// another is no progress on this one.
    #[serde(default)]
    pub folder: Option<String>,
}

pub fn state_key(rom_id: i64, emulator: &str, name: &str) -> String {
    format!("{rom_id}:{emulator}:{name}")
}

impl State {
    pub fn save_record(&mut self, rom_id: i64, emulator: &str) -> &mut SaveRecord {
        self.saves.entry(save_key(rom_id, emulator)).or_default()
    }

    pub fn hardcore_memory(&self, rom_id: i64, emulator: &str) -> (bool, bool) {
        if let Some(c) = self.channels.get(&channel_key(rom_id)) {
            return (c.held_hardcore, c.pending_hardcore);
        }
        self.saves.get(&save_key(rom_id, emulator)).map_or((false, false), |r| (r.hardcore, r.pending_hardcore))
    }

    pub fn note_exchanged(&mut self, rom_id: i64, emulator: &str, hardcore: bool) {
        let key = save_key(rom_id, emulator);
        if hardcore || self.saves.contains_key(&key) {
            let rec = self.saves.entry(key).or_default();
            rec.hardcore = hardcore;
            rec.pending_hardcore = false;
        }
        if let Some(c) = self.channels.get_mut(&channel_key(rom_id)) {
            c.held_hardcore = hardcore;
            c.pending_hardcore = false;
        }
    }

    pub fn note_pending(&mut self, rom_id: i64, emulator: &str, pending: bool) {
        let key = save_key(rom_id, emulator);
        if pending || self.saves.contains_key(&key) {
            self.saves.entry(key).or_default().pending_hardcore = pending;
        }
        if let Some(c) = self.channels.get_mut(&channel_key(rom_id)) {
            c.pending_hardcore = pending;
        }
    }

    pub fn save_exchanged(&mut self, rom_id: i64, emulator: &str, hash: &str, save_id: Option<i64>, server_updated_at: Option<String>, hardcore: bool) {
        self.save_record(rom_id, emulator).mark_synced(hash, save_id, server_updated_at);
        self.note_exchanged(rom_id, emulator, hardcore);
    }

    pub fn snapshot_held(&mut self, rom_id: i64, emulator: &str, held: ChannelRecord, saved: Option<(&str, Option<i64>, Option<String>)>) {
        let hardcore = held.held_hardcore;
        self.channels.insert(channel_key(rom_id), ChannelRecord { pending_hardcore: false, ..held });
        match saved {
            Some((hash, save_id, updated_at)) => self.save_exchanged(rom_id, emulator, hash, save_id, updated_at, hardcore),
            None => self.note_exchanged(rom_id, emulator, hardcore),
        }
    }

    pub fn push_is_hardcore(&mut self, rom_id: i64, emulator: &str, changed: bool, in_session: bool, session_is_hardcore: impl FnOnce() -> bool) -> bool {
        let (was, pending) = self.hardcore_memory(rom_id, emulator);
        if !changed {
            return was;
        }
        if !in_session {
            return pending;
        }
        let hardcore = session_is_hardcore();
        self.note_pending(rom_id, emulator, hardcore);
        hardcore
    }

    pub fn last_synced_hash(&self, rom_id: i64, emulator: &str) -> Option<&str> {
        self.saves.get(&save_key(rom_id, emulator)).and_then(|r| r.last_hash.as_deref()).filter(|h| !h.is_empty())
    }

    /// Whether the save `hash` names was exchanged by another emulator or core than `emulator`, and not by it.
    pub fn exchanged_only_by_another(&self, rom_id: i64, emulator: &str, hash: &str) -> bool {
        let prefix = save_key(rom_id, "");
        self.last_synced_hash(rom_id, emulator) != Some(hash)
            && self.saves.iter().any(|(k, r)| k.starts_with(&prefix) && r.last_hash.as_deref() == Some(hash))
    }

    pub fn sigil_state(&self, key: &str) -> Option<Vec<u8>> {
        use base64::Engine;
        let b64 = self.sigil.get(key)?;
        base64::engine::general_purpose::STANDARD.decode(b64).ok().filter(|b| !b.is_empty())
    }

    pub fn set_sigil_state(&mut self, key: &str, state: &[u8]) {
        use base64::Engine;
        if state.is_empty() {
            self.sigil.remove(key);
        } else {
            self.sigil.insert(key.to_string(), base64::engine::general_purpose::STANDARD.encode(state));
        }
    }

    pub fn attribute_states(&mut self, rom_id: i64, emulator: &str, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let list = self.state_names.entry(save_key(rom_id, emulator)).or_default();
        list.extend(names.iter().cloned());
        list.sort();
        list.dedup();
    }

    pub fn adopt_server(&mut self, url: &str) -> bool {
        if self.server.is_some() {
            return false;
        }
        self.server = Some(url.to_string());
        true
    }

    fn other_server(&self, url: &str) -> Option<&str> {
        self.server.as_deref().filter(|recorded| *recorded != url)
    }

    pub fn is_of_another_server(&self, url: &str) -> bool {
        self.other_server(url).is_some()
    }

    pub fn bind_server(&mut self, url: &str, state_path: &Path, copies_dir: &Path) -> Vec<String> {
        let Some(from) = self.other_server(url).map(str::to_string) else {
            if self.adopt_server(url) {
                let _ = self.save(state_path);
            }
            return vec![];
        };
        let copy = keep_copy(self, &from, copies_dir);
        *self = State { server: Some(url.to_string()), base: self.base.take(), ..State::default() };

        let mut note = format!(
            "This is a different server than before ({from}), so the list of installed games and the sync records start afresh: an id means a different game on each server. Your game files weren't touched."
        );
        match copy {
            Ok(path) => note.push_str(&format!(" A copy of the old records is at {}.", path.display())),
            Err(e) => note.push_str(&format!(" A copy of the old records couldn't be kept: {e}.")),
        }
        let mut notes = vec![note];
        if let Err(e) = self.replace_on_disk(state_path) {
            notes.push(format!("Couldn't save the sync records: {e}"));
        }
        notes
    }

    fn replace_on_disk(&mut self, path: &Path) -> Result<()> {
        let _lock = FileLock::acquire(path, LOCK_WAIT);
        let mine = serde_json::to_value(&*self)?;
        write_atomic(path, &serde_json::to_vec_pretty(&mine)?)?;
        self.base = Some(mine);
        Ok(())
    }

    pub fn load_for(path: &Path, signed_in_to: Option<&str>) -> Result<State> {
        let mut state = State::load(path)?;
        if let Some(url) = signed_in_to {
            if state.adopt_server(url) {
                let _ = state.save(path);
            }
        }
        Ok(state)
    }

    pub fn load(path: &Path) -> Result<State> {
        let mut state = match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str::<State>(&s)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        state.base = state.snapshot();
        Ok(state)
    }

    fn snapshot(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self).ok()
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        let _lock = FileLock::acquire(path, LOCK_WAIT);
        let mine = serde_json::to_value(&*self)?;
        let on_disk = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<State>(&text).ok())
            .and_then(|state| state.snapshot());
        let merged = match on_disk {
            Some(theirs) => merge3(self.base.as_ref().unwrap_or(&serde_json::Value::Null), &mine, &theirs),
            None => mine,
        };
        write_atomic(path, &serde_json::to_vec_pretty(&merged)?)?;
        if let Ok(mut adopted) = serde_json::from_value::<State>(merged.clone()) {
            adopted.base = Some(merged);
            *self = adopted;
        }
        Ok(())
    }

    pub fn fork(&self) -> Fork {
        Fork { state: self.clone(), started_from: self.snapshot().unwrap_or_default() }
    }

    pub fn join(&mut self, fork: Fork) {
        let (Some(theirs), Some(mine)) = (self.snapshot(), fork.state.snapshot()) else { return };
        let merged = merge3(&fork.started_from, &mine, &theirs);
        if let Ok(mut joined) = serde_json::from_value::<State>(merged) {
            joined.base = self.base.take();
            *self = joined;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_missing_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("sub/state.json");
        assert!(State::load(&p).unwrap().roms.is_empty());
        let mut s = State::default();
        s.saves.insert(save_key(7, "dolphin"), SaveRecord { last_hash: Some("abc".into()), ..Default::default() });
        s.set_sigil_state("psp|ppsspp_standalone|/x", &[1, 2, 3]);
        s.save(&p).unwrap();
        let back = State::load(&p).unwrap();
        assert_eq!(back.saves["7:dolphin"].last_hash.as_deref(), Some("abc"));
        assert_eq!(back.sigil_state("psp|ppsspp_standalone|/x"), Some(vec![1, 2, 3]));
        assert_eq!(back.sigil_state("other"), None);
    }

    #[test]
    fn a_state_file_from_the_diff_era_still_loads() {
        let old = r#"{"roms":{},"saves":{"7:ppsspp":{"files":["SAVEDATA/X/DATA.BIN"],"last_hash":"h","fingerprint":"f","server_save_id":5}}}"#;
        let s: State = serde_json::from_str(old).unwrap();
        assert_eq!(s.saves["7:ppsspp"].last_hash.as_deref(), Some("h"));
        assert_eq!(s.saves["7:ppsspp"].server_save_id, Some(5));
        assert!(s.sigil.is_empty());
    }

    #[test]
    fn marking_a_save_synced_records_what_was_exchanged_and_clears_dirty() {
        let mut r = SaveRecord { dirty: true, ..Default::default() };
        r.mark_synced("h1", Some(42), Some("2026-01-02T03:04:05Z".into()));
        assert_eq!(r.last_hash.as_deref(), Some("h1"));
        assert_eq!(r.server_save_id, Some(42));
        assert_eq!(r.server_updated_at.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert!(!r.dirty);
    }

    #[test]
    fn a_server_that_names_no_save_leaves_the_known_id_alone() {
        let mut r = SaveRecord { server_save_id: Some(7), ..Default::default() };
        r.mark_synced("h2", None, Some("2026-01-02T03:04:05Z".into()));
        assert_eq!(r.server_save_id, Some(7));
    }

    #[test]
    fn a_missing_server_time_is_now_so_the_save_cannot_look_newer_than_the_server_copy() {
        let mut r = SaveRecord::default();
        let before = saves::iso(SystemTime::now());
        r.mark_synced("h3", Some(1), None);
        let after = saves::iso(SystemTime::now());
        let t = r.server_updated_at.expect("a time is recorded");
        assert!(before <= t && t <= after, "{before} <= {t} <= {after}");
    }

    #[test]
    fn save_record_creates_the_entry_once_and_keeps_it() {
        let mut s = State::default();
        s.save_record(3, "dolphin").mark_synced("a", Some(9), Some("t".into()));
        s.save_record(3, "dolphin").dirty = true;
        assert_eq!(s.saves.len(), 1);
        let rec = &s.saves["3:dolphin"];
        assert_eq!((rec.last_hash.as_deref(), rec.server_save_id, rec.dirty), (Some("a"), Some(9), true));
    }

    #[test]
    fn clearing_a_sigil_state_removes_it() {
        let mut s = State::default();
        s.set_sigil_state("k", &[9]);
        s.set_sigil_state("k", &[]);
        assert!(s.sigil.is_empty());
    }

    fn rom(id: i64, name: &str) -> LocalRom {
        LocalRom { rom_id: id, name: name.into(), ..Default::default() }
    }

    fn synced(hash: &str) -> SaveRecord {
        SaveRecord { last_hash: Some(hash.into()), ..Default::default() }
    }

    const HOME: &str = "http://romm.lan:8080";
    const OTHER: &str = "https://romm.example.com";

    fn well_used(server: Option<&str>) -> State {
        let mut s = State { server: server.map(String::from), ..Default::default() };
        s.roms.insert(7, rom(7, "Zelda"));
        s.saves.insert(save_key(7, "snes9x"), synced("h"));
        s.states.insert("7:snes9x:Zelda.state1".into(), StateRecord::default());
        s.state_names.insert(save_key(7, "snes9x"), vec!["Zelda.state1".into()]);
        s.set_sigil_state("snes|snes9x|/x", &[1, 2, 3]);
        s.sigil_unowned.insert("dc|flycast|/x".into(), vec!["VMU.bin".into()]);
        s.channels.insert(channel_key(7), ChannelRecord { channel_id: "c".into(), rom_file_id: 70, held_snapshot_id: Some(5), ..Default::default() });
        s
    }

    fn nothing_but(server: &str) -> serde_json::Value {
        serde_json::to_value(State { server: Some(server.into()), ..Default::default() }).unwrap()
    }

    #[test]
    fn a_state_file_from_before_servers_were_recorded_has_none() {
        let s: State = serde_json::from_str(r#"{"roms":{},"saves":{}}"#).unwrap();
        assert_eq!(s.server, None);
    }

    #[test]
    fn a_state_with_no_server_takes_the_one_signed_in_to_and_keeps_it() {
        let mut s = well_used(None);
        assert!(s.adopt_server(HOME));
        assert_eq!(s.server.as_deref(), Some(HOME));
        assert!(!s.adopt_server(OTHER), "a recorded server is not replaced by asking");
        assert_eq!(s.server.as_deref(), Some(HOME));
        assert_eq!(s.roms.len(), 1);
    }

    #[test]
    fn logging_in_to_the_same_server_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (path, copies) = (t.path().join("state.json"), t.path().join("copies"));
        let mut s = well_used(Some(HOME));
        s.save(&path).unwrap();
        let before = serde_json::to_value(&s).unwrap();
        assert!(s.bind_server(HOME, &path, &copies).is_empty());
        assert_eq!(serde_json::to_value(&s).unwrap(), before);
        assert!(!copies.exists(), "nothing was discarded, so nothing is kept");
    }

    #[test]
    fn an_install_from_before_servers_were_recorded_is_taken_to_be_the_one_logged_in_to() {
        let t = tempfile::tempdir().unwrap();
        let (path, copies) = (t.path().join("state.json"), t.path().join("copies"));
        let mut s = well_used(None);
        s.save(&path).unwrap();
        assert!(s.bind_server(HOME, &path, &copies).is_empty(), "nothing to tell the player");
        assert_eq!(s.roms.len(), 1, "and nothing lost");
        let back = State::load(&path).unwrap();
        assert_eq!((back.server.as_deref(), back.roms.len()), (Some(HOME), 1));
    }

    #[test]
    fn logging_in_to_another_server_starts_a_fresh_state_and_keeps_a_copy_of_the_old() {
        let t = tempfile::tempdir().unwrap();
        let (path, copies) = (t.path().join("state.json"), t.path().join("copies"));
        let mut s = well_used(Some(HOME));
        s.save(&path).unwrap();
        let mut s = State::load(&path).unwrap(); // as the app starts, with what it last wrote as the merge base

        let notes = s.bind_server(OTHER, &path, &copies);

        assert_eq!(serde_json::to_value(&s).unwrap(), nothing_but(OTHER));
        assert_eq!(serde_json::to_value(State::load(&path).unwrap()).unwrap(), nothing_but(OTHER));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains(HOME) && notes[0].contains("afresh") && notes[0].contains("weren't touched"), "{notes:?}");
        let kept: Vec<_> = std::fs::read_dir(&copies).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(kept.len(), 1);
        assert!(notes[0].contains(&kept[0].display().to_string()), "{notes:?}");
        let old: State = serde_json::from_str(&std::fs::read_to_string(&kept[0]).unwrap()).unwrap();
        assert_eq!((old.server.as_deref(), old.roms.len(), old.channels.len(), old.sigil.len()), (Some(HOME), 1, 1, 1));
    }

    #[test]
    fn a_copy_that_cannot_be_kept_does_not_stop_the_new_server_getting_its_own_state() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("state.json");
        let blocked = t.path().join("a-file");
        std::fs::write(&blocked, b"x").unwrap();
        let mut s = well_used(Some(HOME));
        s.save(&path).unwrap();
        let notes = s.bind_server(OTHER, &path, &blocked.join("copies"));
        assert_eq!(serde_json::to_value(&s).unwrap(), nothing_but(OTHER));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("couldn't be kept"), "{notes:?}");
    }

    #[test]
    fn a_state_is_of_another_server_only_when_it_records_a_different_one() {
        assert!(!well_used(Some(HOME)).is_of_another_server(HOME));
        assert!(well_used(Some(HOME)).is_of_another_server(OTHER));
        assert!(!well_used(None).is_of_another_server(HOME));
    }

    #[test]
    fn what_a_login_asks_agrees_with_what_it_then_does() {
        let t = tempfile::tempdir().unwrap();
        for (recorded, url) in [(Some(HOME), HOME), (Some(HOME), OTHER), (None, HOME)] {
            let mut s = well_used(recorded);
            let asked = s.is_of_another_server(url);
            let notes = s.bind_server(url, &t.path().join("state.json"), &t.path().join("copies"));
            assert_eq!(asked, !notes.is_empty(), "{recorded:?} -> {url}: {notes:?}");
        }
    }

    #[test]
    fn records_the_other_program_wrote_for_the_old_server_meanwhile_do_not_survive_the_switch() {
        let t = tempfile::tempdir().unwrap();
        let (path, copies) = (t.path().join("state.json"), t.path().join("copies"));
        let (mut app, mut cli) = two_programs(&path, |s| *s = well_used(Some(HOME)));
        cli.saves.insert(save_key(8, "dolphin"), synced("from-the-cli"));
        cli.roms.insert(8, rom(8, "Melee"));
        cli.save(&path).unwrap();

        app.bind_server(OTHER, &path, &copies);

        assert_eq!(serde_json::to_value(State::load(&path).unwrap()).unwrap(), nothing_but(OTHER));
    }

    #[test]
    fn loading_for_a_signed_in_server_adopts_it_once_and_leaves_a_recorded_server_alone() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("state.json");
        well_used(None).save(&path).unwrap();

        assert_eq!(State::load_for(&path, None).unwrap().server, None);
        assert_eq!(State::load(&path).unwrap().server, None);

        assert_eq!(State::load_for(&path, Some(HOME)).unwrap().server.as_deref(), Some(HOME));
        assert_eq!(State::load(&path).unwrap().server.as_deref(), Some(HOME));

        let s = State::load_for(&path, Some(OTHER)).unwrap();
        assert_eq!((s.server.as_deref(), s.roms.len()), (Some(HOME), 1));
    }

    #[test]
    fn going_back_to_the_first_server_is_another_switch_and_starts_afresh_again() {
        let t = tempfile::tempdir().unwrap();
        let (path, copies) = (t.path().join("state.json"), t.path().join("copies"));
        let mut s = well_used(Some(HOME));
        s.save(&path).unwrap();
        s.bind_server(OTHER, &path, &copies);
        s.roms.insert(9, rom(9, "Metroid"));
        s.bind_server(HOME, &path, &copies);
        assert_eq!(serde_json::to_value(&s).unwrap(), nothing_but(HOME));
    }

    fn two_programs(path: &Path, start: impl FnOnce(&mut State)) -> (State, State) {
        let mut first = State::default();
        start(&mut first);
        first.save(path).unwrap();
        (State::load(path).unwrap(), State::load(path).unwrap())
    }

    #[test]
    fn a_save_keeps_what_another_program_saved_since_this_one_read_the_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.json");
        let (mut app, mut cli) = two_programs(&p, |s| {
            s.roms.insert(1, rom(1, "One"));
        });
        cli.roms.insert(2, rom(2, "Two"));
        cli.saves.insert(save_key(1, "x"), synced("cli"));
        cli.save(&p).unwrap();
        app.saves.insert(save_key(9, "y"), synced("app"));
        app.save(&p).unwrap();

        let on_disk = State::load(&p).unwrap();
        assert!(on_disk.roms.contains_key(&2), "the CLI's install must survive the app's save");
        assert_eq!(on_disk.saves[&save_key(1, "x")].last_hash.as_deref(), Some("cli"));
        assert_eq!(on_disk.saves[&save_key(9, "y")].last_hash.as_deref(), Some("app"));
        assert!(app.roms.contains_key(&2));
    }

    #[test]
    fn an_uninstall_by_one_program_is_not_undone_by_the_other_saving_something_else() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.json");
        let (mut app, mut cli) = two_programs(&p, |s| {
            s.roms.insert(1, rom(1, "One"));
            s.roms.insert(2, rom(2, "Two"));
        });
        app.roms.remove(&1);
        app.save(&p).unwrap();
        cli.saves.insert(save_key(2, "x"), synced("h"));
        cli.save(&p).unwrap();
        let on_disk = State::load(&p).unwrap();
        assert!(!on_disk.roms.contains_key(&1), "game 1 was uninstalled and stays so");
        assert!(on_disk.roms.contains_key(&2) && on_disk.saves.contains_key(&save_key(2, "x")));
    }

    #[test]
    fn a_record_both_programs_changed_goes_to_the_later_save_whole() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.json");
        let (mut app, mut cli) = two_programs(&p, |s| {
            s.saves.insert(save_key(1, "x"), SaveRecord { last_hash: Some("0".into()), server_save_id: Some(5), ..Default::default() });
        });
        cli.saves.get_mut(&save_key(1, "x")).unwrap().last_hash = Some("cli".into());
        cli.save(&p).unwrap();
        let record = app.saves.get_mut(&save_key(1, "x")).unwrap();
        record.last_hash = Some("app".into());
        record.server_save_id = Some(6);
        app.save(&p).unwrap();
        let r = &State::load(&p).unwrap().saves[&save_key(1, "x")];
        assert_eq!((r.last_hash.as_deref(), r.server_save_id), (Some("app"), Some(6)));
    }

    #[test]
    fn saving_over_a_missing_or_unreadable_file_just_writes_this_copy() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("d/state.json");
        let mut s = State::default();
        s.roms.insert(1, rom(1, "One"));
        s.save(&p).unwrap();
        assert!(State::load(&p).unwrap().roms.contains_key(&1));
        std::fs::write(&p, b"{ not json").unwrap();
        s.roms.insert(2, rom(2, "Two"));
        s.save(&p).unwrap();
        assert_eq!(State::load(&p).unwrap().roms.len(), 2, "a damaged file is replaced, as it always was");
    }

    #[test]
    fn many_programs_saving_at_once_lose_nothing() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.json");
        State::default().save(&p).unwrap();
        let n = 8;
        let ready = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n as i64)
            .map(|i| {
                let (p, ready) = (p.clone(), ready.clone());
                std::thread::spawn(move || {
                    let mut mine = State::load(&p).unwrap();
                    ready.wait();
                    mine.roms.insert(i, rom(i, "g"));
                    mine.saves.insert(save_key(i, "x"), synced("h"));
                    mine.save(&p).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let on_disk = State::load(&p).unwrap();
        assert_eq!(on_disk.roms.len(), n, "every writer's install is in the file");
        assert_eq!(on_disk.saves.len(), n);
        let leftovers: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".romm-tmp")).collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_fork_hands_back_only_what_it_changed() {
        let mut live = State::default();
        live.roms.insert(1, rom(1, "One"));
        live.roms.insert(2, rom(2, "Two"));
        let mut work = live.fork();
        live.roms.insert(3, rom(3, "Three"));
        live.roms.remove(&2);
        work.state.saves.insert(save_key(1, "x"), synced("synced"));
        work.state.set_sigil_state("route", &[1, 2, 3]);
        live.join(work);
        assert_eq!(live.saves[&save_key(1, "x")].last_hash.as_deref(), Some("synced"));
        assert_eq!(live.sigil_state("route"), Some(vec![1, 2, 3]));
        assert!(live.roms.contains_key(&3), "the install that finished meanwhile is kept");
        assert!(!live.roms.contains_key(&2), "the uninstall that happened meanwhile is kept");
        assert!(live.roms.contains_key(&1));
    }

    #[test]
    fn a_fork_that_changed_nothing_changes_nothing() {
        let mut live = State::default();
        live.roms.insert(1, rom(1, "One"));
        let work = live.fork();
        live.roms.insert(2, rom(2, "Two"));
        live.join(work);
        assert_eq!(live.roms.len(), 2);
    }

    #[test]
    fn a_forks_own_save_does_not_disturb_the_state_it_came_from() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.json");
        let mut live = State::load(&p).unwrap();
        live.roms.insert(1, rom(1, "One"));
        live.save(&p).unwrap();
        let mut work = live.fork();
        work.state.saves.insert(save_key(1, "x"), synced("h"));
        work.state.save(&p).unwrap(); // what session::pre_play does
        live.roms.insert(2, rom(2, "Two")); // not saved yet
        live.join(work);
        live.save(&p).unwrap();
        let on_disk = State::load(&p).unwrap();
        assert!(on_disk.roms.contains_key(&1) && on_disk.roms.contains_key(&2));
        assert_eq!(on_disk.saves[&save_key(1, "x")].last_hash.as_deref(), Some("h"));
    }

    #[test]
    fn a_state_file_from_before_hardcore_saves_loads_as_casual() {
        let old = r#"{"saves":{"7:snes9x":{"last_hash":"abc","server_save_id":11,"server_updated_at":"2026-01-02T03:04:05Z","dirty":false}}}"#;
        let st: State = serde_json::from_str(old).unwrap();
        let rec = &st.saves["7:snes9x"];
        assert_eq!(rec.last_hash.as_deref(), Some("abc"));
        assert!(!rec.hardcore && !rec.pending_hardcore);
    }

    #[test]
    fn a_finished_exchange_clears_what_a_hardcore_session_left_pending() {
        let mut rec = SaveRecord { pending_hardcore: true, ..Default::default() };
        rec.mark_synced("h", Some(1), None);
        assert!(!rec.pending_hardcore);
    }

    fn with_channel(st: &mut State, held: bool, pending: bool) {
        st.channels.insert(channel_key(7), ChannelRecord { channel_id: "c".into(), rom_file_id: 1, held_hardcore: held, pending_hardcore: pending, ..Default::default() });
    }

    #[test]
    fn nothing_is_remembered_of_a_game_never_synced() {
        assert_eq!(State::default().hardcore_memory(7, "snes9x"), (false, false));
    }

    #[test]
    fn an_install_that_only_used_the_older_engine_answers_from_its_record() {
        let mut st = State::default();
        *st.save_record(7, "snes9x") = SaveRecord { hardcore: true, pending_hardcore: true, ..Default::default() };
        assert_eq!(st.hardcore_memory(7, "snes9x"), (true, true));
        assert_eq!(st.hardcore_memory(7, "other-core"), (false, false), "another emulator's save is another record");
    }

    #[test]
    fn the_channel_record_outranks_the_older_one_once_there_is_one() {
        let mut st = State::default();
        st.save_record(7, "snes9x").hardcore = true;
        with_channel(&mut st, false, false);
        assert_eq!(st.hardcore_memory(7, "snes9x"), (false, false), "it is the newer of the two, and says casual");
    }

    #[test]
    fn an_exchange_tells_both_records() {
        let mut st = State::default();
        st.save_record(7, "snes9x").pending_hardcore = true;
        with_channel(&mut st, false, true);
        st.note_exchanged(7, "snes9x", true);
        assert_eq!(st.hardcore_memory(7, "snes9x"), (true, false));
        let r = &st.saves[&save_key(7, "snes9x")];
        assert!(r.hardcore && !r.pending_hardcore, "the older record agrees");

        st.note_exchanged(7, "snes9x", false);
        assert_eq!(st.hardcore_memory(7, "snes9x"), (false, false));
        assert!(!st.saves[&save_key(7, "snes9x")].hardcore, "and a later casual exchange is not hidden by an earlier hardcore one");
    }

    #[test]
    fn a_casual_exchange_makes_no_record_that_has_nothing_to_say() {
        let mut st = State::default();
        st.note_exchanged(7, "snes9x", false);
        assert!(st.saves.is_empty() && st.channels.is_empty());
        st.note_exchanged(7, "snes9x", true);
        assert_eq!(st.saves.len(), 1);
        assert!(st.channels.is_empty());
    }

    #[test]
    fn pending_hardcore_is_told_to_both_and_a_casual_session_clears_it() {
        let mut st = State::default();
        with_channel(&mut st, false, false);
        st.note_pending(7, "snes9x", true);
        assert!(st.saves[&save_key(7, "snes9x")].pending_hardcore && st.channels[&channel_key(7)].pending_hardcore);
        st.note_pending(7, "snes9x", false);
        assert!(!st.saves[&save_key(7, "snes9x")].pending_hardcore && !st.channels[&channel_key(7)].pending_hardcore);

        let mut casual_only = State::default();
        casual_only.note_pending(7, "snes9x", false);
        assert!(casual_only.saves.is_empty(), "a casual session adds nothing to remember");
    }

    #[derive(Clone, Copy, Debug)]
    enum Op {
        Exchanged(bool),
        Pending(bool),
        OlderExchange(bool),
        SnapshotWithSave(bool),
        SnapshotNoSave(bool),
        Push { changed: bool, in_session: bool, session_is_hardcore: bool },
    }

    fn all_ops() -> Vec<Op> {
        let mut ops = vec![];
        for b in [false, true] {
            ops.extend([Op::Exchanged(b), Op::Pending(b), Op::OlderExchange(b), Op::SnapshotWithSave(b), Op::SnapshotNoSave(b)]);
            for changed in [false, true] {
                for in_session in [false, true] {
                    ops.push(Op::Push { changed, in_session, session_is_hardcore: b });
                }
            }
        }
        ops
    }

    type Model = (bool, bool);

    fn model_step(m: &mut Model, op: Op) -> Option<bool> {
        match op {
            Op::Exchanged(h) | Op::OlderExchange(h) | Op::SnapshotWithSave(h) | Op::SnapshotNoSave(h) => *m = (h, false),
            Op::Pending(p) => m.1 = p,
            Op::Push { changed, in_session, session_is_hardcore } => {
                return Some(match (changed, in_session) {
                    (false, _) => m.0,
                    (true, false) => m.1,
                    (true, true) => {
                        m.1 = session_is_hardcore;
                        session_is_hardcore
                    }
                });
            }
        }
        None
    }

    fn apply(st: &mut State, op: Op) -> Option<bool> {
        const ROM: i64 = 7;
        let held = |h: bool| ChannelRecord { channel_id: "c".into(), rom_file_id: 1, held_snapshot_id: Some(5), held_hardcore: h, pending_hardcore: true, ..Default::default() };
        match op {
            Op::Exchanged(h) => st.note_exchanged(ROM, "snes9x", h),
            Op::Pending(p) => st.note_pending(ROM, "snes9x", p),
            Op::OlderExchange(h) => st.save_exchanged(ROM, "snes9x", "hash", Some(1), None, h),
            Op::SnapshotWithSave(h) => st.snapshot_held(ROM, "snes9x", held(h), Some(("hash", Some(1), None))),
            Op::SnapshotNoSave(h) => st.snapshot_held(ROM, "snes9x", held(h), None),
            Op::Push { changed, in_session, session_is_hardcore } => return Some(st.push_is_hardcore(ROM, "snes9x", changed, in_session, || session_is_hardcore)),
        }
        None
    }

    fn check(st: &State, m: Model, history: &[Op]) {
        assert_eq!(st.hardcore_memory(7, "snes9x"), m, "the answer, after {history:?}");
        match st.saves.get(&save_key(7, "snes9x")) {
            Some(r) => assert_eq!((r.hardcore, r.pending_hardcore), m, "the older engine's record, after {history:?}"),
            None => assert_eq!(m, (false, false), "no older record, yet the model remembers something, after {history:?}"),
        }
        if let Some(c) = st.channels.get(&channel_key(7)) {
            assert_eq!((c.held_hardcore, c.pending_hardcore), m, "the snapshot engine's record, after {history:?}");
        }
    }

    fn run(history: &[Op]) {
        let (mut st, mut m) = (State::default(), (false, false));
        for (i, op) in history.iter().enumerate() {
            let told = apply(&mut st, *op);
            assert_eq!(told, model_step(&mut m, *op), "what a push was told, after {:?}", &history[..=i]);
            check(&st, m, &history[..=i]);
        }
    }

    #[test]
    fn every_order_of_up_to_four_events_leaves_both_engines_remembering_what_a_single_memory_would() {
        let ops = all_ops();
        let mut seen = 0usize;
        let mut histories: Vec<Vec<Op>> = vec![vec![]];
        for _ in 0..4 {
            let mut next = vec![];
            for h in &histories {
                for op in &ops {
                    let mut longer = h.clone();
                    longer.push(*op);
                    run(&longer);
                    seen += 1;
                    next.push(longer);
                }
            }
            histories = next;
        }
        assert_eq!(seen, ops.len() + ops.len().pow(2) + ops.len().pow(3) + ops.len().pow(4));
    }

    #[test]
    fn long_random_runs_of_events_do_too() {
        let ops = all_ops();
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..3000 {
            let history: Vec<Op> = (0..40).map(|_| ops[(next() % ops.len() as u64) as usize]).collect();
            run(&history);
        }
    }

    #[test]
    fn a_snapshot_with_no_save_in_it_still_brings_the_older_record_into_line_with_the_channel() {
        let mut st = State::default();
        st.note_pending(7, "snes9x", true);
        st.note_exchanged(7, "snes9x", true);
        assert_eq!(st.hardcore_memory(7, "snes9x"), (true, false));
        let casual = ChannelRecord { channel_id: "c".into(), rom_file_id: 1, held_snapshot_id: Some(9), held_hardcore: false, ..Default::default() };
        st.snapshot_held(7, "snes9x", casual, None);
        let older = &st.saves[&save_key(7, "snes9x")];
        assert!(!older.hardcore && !older.pending_hardcore, "the older engine would still have marked the next push as hardcore");
        assert_eq!(st.hardcore_memory(7, "snes9x"), (false, false));
    }

    #[test]
    fn a_push_is_not_hardcore_just_because_the_other_engine_was() {
        for (older_first, expect) in [(true, true), (false, false)] {
            let mut st = State::default();
            if older_first {
                st.save_exchanged(7, "snes9x", "h", Some(1), None, expect);
            } else {
                let held = ChannelRecord { channel_id: "c".into(), rom_file_id: 1, held_snapshot_id: Some(1), held_hardcore: expect, ..Default::default() };
                st.snapshot_held(7, "snes9x", held, Some(("h", Some(1), None)));
            }
            assert_eq!(st.push_is_hardcore(7, "snes9x", false, false, || unreachable!("no session asked")), expect);
        }
    }

    #[test]
    fn records_that_already_disagree_on_disk_are_settled_by_the_channel_for_either_engine() {
        let mut st = State::default();
        *st.save_record(7, "snes9x") = SaveRecord { hardcore: true, pending_hardcore: true, ..Default::default() };
        st.channels.insert(channel_key(7), ChannelRecord { channel_id: "c".into(), rom_file_id: 1, held_hardcore: false, pending_hardcore: false, ..Default::default() });
        assert!(!st.push_is_hardcore(7, "snes9x", false, false, || unreachable!()), "unchanged: what the channel's last exchange made it");
        assert!(!st.push_is_hardcore(7, "snes9x", true, false, || unreachable!()), "changed outside a session: nothing pending, so casual");
    }

    #[test]
    fn a_casual_session_never_makes_a_record_and_the_session_is_only_asked_when_one_just_ended() {
        let mut st = State::default();
        assert!(!st.push_is_hardcore(7, "snes9x", true, true, || false));
        assert!(st.saves.is_empty() && st.channels.is_empty(), "a casual session adds nothing to remember");
        assert!(!st.push_is_hardcore(7, "snes9x", true, false, || unreachable!("no session just ended")));
        assert!(st.push_is_hardcore(7, "snes9x", true, true, || true));
        assert!(st.saves[&save_key(7, "snes9x")].pending_hardcore && st.channels.is_empty(), "remembered at once, and no channel record made for it");
    }
}
