//! Argosy's RetroArch save states, which this app takes in but does not write back.
//!
//! Argosy stores them two ways, neither under the name RetroArch reads:
//! - as ordinary states, labelled with the core and named `<game> [yyyy-mm-dd_hh-mm-ss].state1` (a named channel adds
//!   `.<channel>` before the extension);
//! - on RomM 5.5, its built-in emulator banks them in the game's snapshot, by core and slot, labelled `libretro`.
//!
//! Both are the core's bare serialised state, which RetroArch loads as it is.

use std::collections::BTreeMap;

use crate::api::types::{StateBank, StateInfo};
use crate::state::{IncomingState, StateRecord};

const BANK_EMULATOR: &str = "libretro";

#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub info: StateInfo,
    /// When the state was made, as `yyyy-mm-ddThh:mm:ss` in UTC.
    pub written: String,
}

impl Candidate {
    pub fn source(&self) -> String {
        format!("{}:{}", self.info.id, self.info.content_hash.as_deref().unwrap_or(&self.info.updated_at))
    }
}

/// A server or file time cut to whole seconds, so that the two can be compared as text.
pub(crate) fn when(time: &str) -> String {
    time.get(..19).unwrap_or(time).replace(' ', "T")
}

fn core_key(core: &str) -> String {
    let core = core.to_ascii_lowercase();
    // Argosy 3.12 banks Virtual Boy states under the name RomM's web player gives the core.
    if core == "beetle_vb" {
        return "mednafen_vb".into();
    }
    core.strip_suffix("_gles2").or_else(|| core.strip_suffix("_gles3")).map(str::to_string).unwrap_or(core)
}

/// What follows the game's name in a state file for bank slot `slot`.
fn slot_suffix(slot: &str) -> Option<String> {
    match slot {
        "auto" => Some(".state.auto".into()),
        "0" => Some(".state".into()),
        n if !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()) => Some(format!(".state{n}")),
        _ => None,
    }
}

/// The slot suffix and time of a name Argosy uploaded outside any named channel. Other clients stamp their names
/// differently (RomM's browser player uses a space and milliseconds), so only Argosy's own form is taken.
fn argosy_name(file_name: &str) -> Option<(String, String)> {
    const STAMP: usize = "yyyy-mm-dd_hh-mm-ss".len();
    let at = file_name.rfind(" [")?;
    let rest = &file_name[at + 2..];
    let stamp = rest.get(..STAMP)?;
    let shaped = stamp.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 | 13 | 16 => b == b'-',
        10 => b == b'_',
        _ => b.is_ascii_digit(),
    });
    let slot = rest[STAMP..].strip_prefix("].state")?;
    if !shaped {
        return None;
    }
    let suffix = match slot {
        "" => ".state".into(),
        ".auto" => ".state.auto".into(),
        number => slot_suffix(number)?,
    };
    let written = format!("{}T{}", &stamp[..10], stamp[11..].replace('-', ":"));
    Some((suffix, written))
}

/// Argosy's newest state for each slot of `core`, under the names RetroArch gives the slots of `stem`.
pub(crate) fn candidates(all: &[StateInfo], bank: &StateBank, core: &str, stem: &str) -> BTreeMap<String, Candidate> {
    let core = core_key(core);
    let mut out: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut offer = |suffix: String, info: &StateInfo, written: String| {
        let name = format!("{stem}{suffix}");
        if out.get(&name).is_none_or(|c| (c.written.as_str(), c.info.id) < (written.as_str(), info.id)) {
            out.insert(name, Candidate { info: info.clone(), written });
        }
    };
    for s in all.iter().filter(|s| !s.is_channel_managed()) {
        if s.emulator.as_deref().is_some_and(|e| core_key(e) == core) {
            if let Some((suffix, written)) = argosy_name(&s.file_name) {
                offer(suffix, s, written);
            }
        }
    }
    for (_, slots) in bank.iter().filter(|(c, _)| core_key(c) == core) {
        for (slot, entry) in slots {
            let banked = all.iter().find(|s| s.id == entry.id && s.emulator.as_deref() == Some(BANK_EMULATOR));
            if let (Some(suffix), Some(s)) = (slot_suffix(slot), banked) {
                offer(suffix, s, when(&s.updated_at));
            }
        }
    }
    out
}

/// What is in a slot on this device.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Here<'a> {
    pub hash: &'a str,
    pub modified: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Argosy's state goes into the slot.
    Apply,
    /// Argosy's state is new and the slot has changed here too.
    Conflict,
    /// Argosy's state is new to us but older than what we have; note it and carry on as usual.
    Stale,
    /// The slot still holds the copy taken from Argosy, so there is nothing to upload.
    Keep,
    /// The slot holds Argosy's copy and a newer state of this app's own has appeared for it.
    TakeOurs,
    /// Nothing to do with Argosy.
    Pass,
}

fn is_news(found: &Candidate, seen: Option<&IncomingState>) -> bool {
    seen.is_none_or(|s| s.source != found.source() && found.written >= s.written)
}

/// Whether the slot holds what was last exchanged, so that replacing it loses nothing made here.
fn as_synced(hash: &str, base: Option<&StateRecord>, seen: Option<&IncomingState>) -> bool {
    base.is_some_and(|b| b.local_hash == hash) || seen.is_some_and(|s| s.local_hash == hash)
}

/// `ours` is the state of the same name this app uploads, and `base` its record.
pub(crate) fn step(
    here: Option<Here>,
    ours: Option<&StateInfo>,
    base: Option<&StateRecord>,
    found: Option<&Candidate>,
    seen: Option<&IncomingState>,
) -> Step {
    if let Some(found) = found.filter(|f| is_news(f, seen)) {
        if ours.is_some_and(|s| when(&s.updated_at) >= found.written) {
            return Step::Stale;
        }
        return match here {
            None => Step::Apply,
            Some(h) if found.info.content_hash.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(h.hash)) => Step::Apply,
            Some(h) if as_synced(h.hash, base, seen) => Step::Apply,
            Some(h) if base.is_none() && when(h.modified) >= found.written => Step::Stale,
            Some(_) => Step::Conflict,
        };
    }
    holding(here, ours, base, seen)
}

/// The part of [`step`] that doesn't depend on what Argosy has now.
pub(crate) fn holding(here: Option<Here>, ours: Option<&StateInfo>, base: Option<&StateRecord>, seen: Option<&IncomingState>) -> Step {
    let (Some(here), Some(seen)) = (here, seen) else { return Step::Pass };
    if seen.local_hash != here.hash {
        return Step::Pass;
    }
    match (ours, base) {
        (None, _) => Step::Keep,
        (Some(s), None) if when(&s.updated_at) > seen.written => Step::TakeOurs,
        (Some(_), None) => Step::Keep,
        (Some(_), Some(_)) => Step::Pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::types::BankedState;

    fn info(id: i64, name: &str, emulator: &str, updated: &str) -> StateInfo {
        StateInfo {
            id,
            rom_id: 7,
            file_name: name.into(),
            file_size_bytes: 3,
            emulator: Some(emulator.into()),
            updated_at: updated.into(),
            missing_from_fs: false,
            channel_id: None,
            content_hash: Some(format!("hash{id}")),
        }
    }

    fn names(found: &BTreeMap<String, Candidate>) -> Vec<(&str, i64)> {
        found.iter().map(|(n, c)| (n.as_str(), c.info.id)).collect()
    }

    #[test]
    fn argosys_uploads_land_in_the_slots_they_name() {
        let all = [
            info(1, "Zelda (U) [2026-12-20_10-00-00].state0", "snes9x", "x"),
            info(2, "Zelda (U) [2026-12-21_10-00-00].state0", "snes9x", "x"),
            info(3, "Zelda (U) [2026-12-20_10-00-00].state12", "snes9x", "x"),
            info(4, "Zelda (U) [2026-12-20_10-00-00].state.auto", "snes9x", "x"),
            info(5, "Zelda (U) [2026-12-22_10-00-00].hard mode.state1", "snes9x", "x"),
            info(6, "Zelda (U) [2026-12-22 10-00-00-123].state", "snes9x", "x"),
            info(7, "Zelda (U) [2026-12-22_10-00-00].state2", "bsnes", "x"),
            info(8, "Zelda.state3", "snes9x", "x"),
        ];
        let found = candidates(&all, &StateBank::new(), "snes9x", "Zelda");
        assert_eq!(names(&found), [("Zelda.state", 2), ("Zelda.state.auto", 4), ("Zelda.state12", 3)]);
        assert_eq!(found["Zelda.state"].written, "2026-12-21T10:00:00");
    }

    #[test]
    fn banked_states_are_found_by_core_and_slot_and_only_when_argosy_made_them() {
        let mut all = vec![
            info(1, "a", "libretro", "2026-12-20T10:00:00+00:00"),
            info(2, "b", "libretro", "2026-12-20T10:00:00+00:00"),
            info(3, "c", "snes9x", "2026-12-20T10:00:00+00:00"),
            info(4, "Zelda [2026-12-24_10-00-00].state1", "mupen64plus_next", "x"),
        ];
        all[..3].iter_mut().for_each(|s| s.channel_id = Some("chan".into()));
        let slot = |id| BankedState { id };
        let bank: StateBank = [(
            "mupen64plus_next".to_string(),
            [("auto", 1), ("1", 2), ("2", 3), ("../x", 2)].into_iter().map(|(k, id)| (k.to_string(), slot(id))).collect(),
        )]
        .into_iter()
        .collect();
        let found = candidates(&all, &bank, "mupen64plus_next_gles3", "Zelda");
        assert_eq!(names(&found), [("Zelda.state.auto", 1), ("Zelda.state1", 4)], "the newer upload beats the banked one; a web player's is left");
    }

    #[test]
    fn virtual_boy_states_are_found_under_either_name_argosy_gives_the_core() {
        let mut all = vec![info(1, "a", "libretro", "2026-12-20T10:00:00+00:00"), info(2, "Red [2026-12-21_10-00-00].state2", "mednafen_vb", "x")];
        all[0].channel_id = Some("chan".into());
        let bank: StateBank = [("beetle_vb".to_string(), [("1".to_string(), BankedState { id: 1 })].into_iter().collect())].into_iter().collect();
        let found = candidates(&all, &bank, "mednafen_vb", "Red");
        assert_eq!(names(&found), [("Red.state1", 1), ("Red.state2", 2)]);
    }

    #[test]
    fn what_to_do_with_a_slot() {
        let found = Candidate { info: info(9, "n", "snes9x", "x"), written: "2026-12-21T10:00:00".into() };
        let ours = |at: &str| info(1, "Zelda.state1", "retroarch", at);
        let base = StateRecord { local_hash: "synced".into(), ..Default::default() };
        let seen = IncomingState { source: "4:old".into(), written: "2026-12-19T10:00:00".into(), local_hash: "taken".into() };
        let here = |hash: &'static str, modified: &'static str| Some(Here { hash, modified });
        let later = "2026-12-22T00:00:00Z";
        let earlier = "2026-12-18T00:00:00Z";

        assert_eq!(step(None, None, None, Some(&found), None), Step::Apply);
        assert_eq!(step(here("hash9", later), None, None, Some(&found), None), Step::Apply, "already the same");
        assert_eq!(step(here("mine", earlier), None, None, Some(&found), None), Step::Conflict, "never synced, and older");
        assert_eq!(step(here("mine", later), None, None, Some(&found), None), Step::Stale, "made here since");
        assert_eq!(step(here("synced", later), None, Some(&base), Some(&found), None), Step::Apply);
        assert_eq!(step(here("taken", later), None, None, Some(&found), Some(&seen)), Step::Apply);
        assert_eq!(step(here("mine", earlier), None, Some(&base), Some(&found), None), Step::Conflict);
        assert_eq!(step(None, Some(&ours(later)), None, Some(&found), None), Step::Stale);
        assert_eq!(step(None, Some(&ours(earlier)), None, Some(&found), None), Step::Apply);

        let current = IncomingState { source: found.source(), written: found.written.clone(), local_hash: "taken".into() };
        assert_eq!(step(here("taken", later), None, None, Some(&found), Some(&current)), Step::Keep);
        assert_eq!(step(here("mine", later), None, None, Some(&found), Some(&current)), Step::Pass, "overwritten here");
        assert_eq!(step(None, None, None, Some(&found), Some(&current)), Step::Pass, "deleted here: not brought back");
        assert_eq!(step(here("taken", later), Some(&ours(later)), None, Some(&found), Some(&current)), Step::TakeOurs);
        assert_eq!(step(here("taken", later), Some(&ours(earlier)), None, Some(&found), Some(&current)), Step::Keep);
        assert_eq!(step(here("taken", later), Some(&ours(later)), Some(&base), Some(&found), Some(&current)), Step::Pass);
    }
}
