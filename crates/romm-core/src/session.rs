//! One play session: pull saves → run the emulator → push.
//!
//! Network trouble never blocks playing and never loses data: if the pre-launch pull fails you
//! still play, and if the post-session push fails nothing is marked as synced, so the next sync
//! finds the save still changed and uploads it. Nor does trouble with this app's own records on
//! this computer: if they can't be written, or a folder can't be looked at, you still play, what
//! the session earned still goes up, and the player is told (`PlayOutcome::local_notes`).
//! (Which files are a game's save is worked out from the game's id each time, by `unit`; nothing
//! is attributed by watching folders around a session. Only save *states* in shared folders still
//! are.)
//!
//! The session is split into `pre_play`, `run_emulator` and `post_play` so a GUI can
//! hold its database lock only during the two short sync phases, not for the hours
//! an emulator might run. `play` composes them for the CLI.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use tokio::process::Command;

use crate::api::types::PlaySession;
use crate::api::RommClient;
use crate::error::{Error, Result};
use crate::resolve::{Resolver, Unsyncable};
use crate::saves::{self, StatSnapshot, SLOT};
use crate::state::{LocalRom, State};
use crate::states::{self, StateOptions, StateReport};
use crate::sync::{ConflictPolicy, EmuEnv, SyncReport, Syncer};

#[derive(Debug, Default)]
pub struct PlayOutcome {
    pub pull: Option<SyncReport>,
    pub pull_error: Option<String>,
    pub push: Option<SyncReport>,
    pub push_error: Option<String>,
    pub state_pull: Option<StateReport>,
    pub state_push: Option<StateReport>,
    pub state_error: Option<String>,
    pub exit_code: Option<i32>,
    pub elapsed: Duration,
    pub changed_states: Vec<String>,
    /// What went wrong with this app's own records on this computer, worded for the player. Never a
    /// reason to fail the session (see `pre_play`).
    pub local_notes: Vec<String>,
}

impl PlayOutcome {
    /// What to tell the player when the sync before launch failed.
    pub fn pull_note(&self) -> Option<String> {
        self.pull_error.as_ref().map(|e| format!("Couldn't sync before launch (offline?): {e}"))
    }

    /// What to tell the player when the saves couldn't be uploaded afterwards.
    pub fn push_note(&self) -> Option<String> {
        self.push_error.as_ref().map(|e| format!("Couldn't upload saves: {e}. They're tracked and will upload on the next sync."))
    }

    /// What to tell the player when the save states couldn't be synced.
    pub fn states_note(&self) -> Option<String> {
        self.state_error.as_ref().map(|e| format!("Save states weren't synced: {e}"))
    }

    /// Every note for the player: the syncs' in the order things happened, then what went wrong with
    /// this app's own records.
    pub fn notes(&self) -> Vec<String> {
        [self.pull_note(), self.push_note(), self.states_note()].into_iter().flatten().chain(self.local_notes.iter().cloned()).collect()
    }

    /// What the syncs did, the saves and the states each totalled over the pull and the push.
    pub fn reports(&self) -> (SyncReport, StateReport) {
        let (mut saves, mut states) = (SyncReport::default(), StateReport::default());
        for r in [&self.pull, &self.push].into_iter().flatten() {
            saves.merge(r.clone());
        }
        for r in [&self.state_pull, &self.state_push].into_iter().flatten() {
            states.merge(r.clone());
        }
        (saves, states)
    }
}

/// Everything `pre_play` learned, handed to `post_play`.
pub struct Pre {
    pub pull: Option<SyncReport>,
    pub pull_error: Option<String>,
    pub state_pull: Option<StateReport>,
    pub state_error: Option<String>,
    pub local_notes: Vec<String>,
    before_states: Option<StatSnapshot>,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub exit_code: Option<i32>,
    pub elapsed: Duration,
    pub started: SystemTime,
    pub ended: SystemTime,
}

fn leaf(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Everything one game's sync needs besides the game: who to talk to and as which device, where
/// backups go, how a conflict is settled, and whether states are synced along with the saves.
#[derive(Clone, Copy)]
pub struct SyncCtx<'a> {
    pub client: &'a RommClient,
    pub device_id: &'a str,
    pub backup_dir: &'a Path,
    pub policy: ConflictPolicy,
    /// `None` leaves save states alone.
    pub states: Option<&'a StateOptions>,
}

/// What one round of syncing a game did: its saves, then its states. A failure is kept, not
/// raised, and one failing does not stop the other from being tried; what a failure means (a
/// note, an exit code, a failed job) is for the caller to say.
#[derive(Debug)]
pub struct GameSync {
    pub saves: Result<SyncReport>,
    /// `None` when states were not synced.
    pub states: Option<Result<StateReport>>,
}

impl SyncCtx<'_> {
    /// Syncs `rom`'s saves, then its states when `self.states` is set. `play` is recorded with the
    /// server when the saves are synced. The caller saves `state` afterwards.
    pub async fn sync_game(&self, state: &mut State, rom: &LocalRom, env: &EmuEnv, play: Option<PlaySession>) -> GameSync {
        let saves = {
            let mut s = Syncer { client: self.client, device_id: self.device_id, state: &mut *state, backup_dir: self.backup_dir.to_path_buf(), policy: self.policy };
            s.sync_rom(rom, env, play).await
        };
        let states = match self.states {
            Some(opts) => Some(states::sync_states_for_device(self.client, Some(self.device_id), state, self.backup_dir, rom, env, self.policy, opts).await),
            None => None,
        };
        GameSync { saves, states }
    }
}

/// How the sync of one installed game ended. The desktop app and the CLI both sync installed games, one
/// by one or all of them, and both say the same things about how it went: this is where that is decided,
/// so they cannot drift apart (they had: the app listed every game with no emulator as skipped, which
/// the CLI, following `Unsyncable`'s own rule, never did).
#[derive(Debug)]
pub enum GameOutcome {
    /// No emulator is set for the game's platform, so nothing here keeps its saves. Not worth a word
    /// when syncing everything; a caller that was asked for this one game can say why.
    NothingToSync(String),
    /// An emulator is set but can't be used (not installed, or its data folder can't be worked out):
    /// something the user will want to hear about.
    Skipped(String),
    /// The round ran. The saves failing as a whole is an `Err`. A failure of the states is not: the saves
    /// were synced and that stands, so it is kept in `states.failed` as `states: <why>`.
    Synced { saves: Result<SyncReport>, states: StateReport },
}

impl GameOutcome {
    /// Whether something went wrong that a caller should count as a failure (an exit code, say): the
    /// game was skipped for a problem, or a sync failed as a whole or for any of its files.
    pub fn failed(&self) -> bool {
        match self {
            GameOutcome::NothingToSync(_) => false,
            GameOutcome::Skipped(_) => true,
            GameOutcome::Synced { saves, states } => saves.as_ref().map_or(true, |r| !r.failed.is_empty()) || !states.failed.is_empty(),
        }
    }
}

/// Syncs one installed game with the emulator set for its platform. Saves first, then states when
/// `cx.states` is set; see `GameOutcome` for what the result says. The caller saves `state` afterwards,
/// whatever the outcome: what was exchanged has to be recorded even when part of it failed, or the next
/// sync would repeat it.
pub async fn sync_installed(cx: &SyncCtx<'_>, resolver: &Resolver<'_>, state: &mut State, rom: &LocalRom) -> GameOutcome {
    let env = match resolver.env_for_sync(&rom.platform_slug) {
        Ok(env) => env,
        Err(Unsyncable::NoEmulator(why)) => return GameOutcome::NothingToSync(why),
        Err(Unsyncable::Unavailable(why)) => return GameOutcome::Skipped(why),
    };
    let round = cx.sync_game(state, rom, &env, None).await;
    let mut states = StateReport::default();
    match round.states {
        Some(Ok(r)) => states = r,
        Some(Err(e)) => states.failed.push(format!("states: {e}")),
        None => {}
    }
    GameOutcome::Synced { saves: round.saves, states }
}

/// What a sweep over several games came to: the reports added up, and the games that could not be
/// synced, each with the reason. Built by `add`ing each game's outcome, so every caller counts the
/// same way.
#[derive(Debug, Default)]
pub struct SyncTotals {
    pub saves: SyncReport,
    pub states: StateReport,
    /// `<game>: <why>`, for each game that was skipped or whose saves failed as a whole.
    pub skipped: Vec<String>,
}

impl SyncTotals {
    pub fn add(&mut self, game: &str, outcome: GameOutcome) {
        match outcome {
            GameOutcome::NothingToSync(_) => {}
            GameOutcome::Skipped(why) => self.skipped.push(format!("{game}: {why}")),
            GameOutcome::Synced { saves, states } => {
                match saves {
                    Ok(r) => self.saves.merge(r),
                    Err(e) => self.skipped.push(format!("{game}: {e}")),
                }
                self.states.merge(states);
            }
        }
    }
}

/// One round of syncing with each failure turned into the message that goes with it: what the
/// two sync phases of a session keep, whichever phase it was.
struct Folded {
    saves: Option<SyncReport>,
    saves_error: Option<String>,
    states: Option<StateReport>,
    states_error: Option<String>,
}

impl From<GameSync> for Folded {
    fn from(round: GameSync) -> Folded {
        let (saves, saves_error) = match round.saves {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let (states, states_error) = match round.states {
            Some(Ok(r)) => (Some(r), None),
            Some(Err(e)) => (None, Some(e.to_string())),
            None => (None, None),
        };
        Folded { saves, saves_error, states, states_error }
    }
}

/// Adds `note` unless it is already there: a records file that can't be written fails at each of the
/// places a session writes it, and the player needs to hear of it once.
fn note_once(notes: &mut Vec<String>, note: String) {
    if !notes.contains(&note) {
        notes.push(note);
    }
}

fn records_note(e: &Error) -> String {
    format!("Couldn't update the sync records on this computer: {e}. Your saves aren't affected; the next sync will check them again.")
}

fn state_folder_note(e: &std::io::Error) -> String {
    format!("Couldn't look at the save-state folder: {e}. Save states made in this session weren't picked up.")
}

/// Phase 1: pull saves (and states), then snapshot the shared state folder. Failures to reach the
/// server, and to write the records or look at the folder, are recorded, not raised: nothing in
/// here is a reason not to start the game.
pub async fn pre_play(cx: &SyncCtx<'_>, state: &mut State, state_path: &Path, rom: &LocalRom, env: &EmuEnv) -> Pre {
    let round = Folded::from(cx.sync_game(state, rom, env, None).await);
    let mut pre = Pre { pull: round.saves, pull_error: round.saves_error, state_pull: round.states, state_error: round.states_error, local_notes: vec![], before_states: None };
    if let Err(e) = state.save(state_path) {
        note_once(&mut pre.local_notes, records_note(&e));
    }

    if cx.states.is_some() {
        let roots = env.state_watch_roots();
        if !roots.is_empty() {
            match saves::snapshot_stat(&env.data_root, &roots) {
                Ok(before) => pre.before_states = Some(before),
                Err(e) => note_once(&mut pre.local_notes, state_folder_note(&e)),
            }
        }
    }
    pre
}

/// Phase 2: run the emulator to completion. Touches no state, so no lock is needed.
pub async fn run_emulator(mut cmd: Command, emulator_name: &str) -> Result<Run> {
    let started = SystemTime::now();
    let t0 = Instant::now();
    let status = cmd
        .status()
        .await
        .map_err(|e| Error::msg(format!("could not start {emulator_name}: {e}")))?;
    Ok(Run { exit_code: status.code(), elapsed: t0.elapsed(), started, ended: SystemTime::now() })
}

/// Phase 3: attribute changed states, then push saves, states and playtime. As in `pre_play`, nothing
/// that goes wrong on this computer stops the push or loses the outcome: the saves and the play time
/// are what the session was for.
pub async fn post_play(cx: &SyncCtx<'_>, state: &mut State, state_path: &Path, rom: &LocalRom, env: &EmuEnv, pre: Pre, run: &Run) -> PlayOutcome {
    let mut out = PlayOutcome {
        pull: pre.pull,
        pull_error: pre.pull_error,
        state_pull: pre.state_pull,
        state_error: pre.state_error,
        exit_code: run.exit_code,
        elapsed: run.elapsed,
        local_notes: pre.local_notes,
        ..Default::default()
    };

    if let Some(before) = pre.before_states {
        match saves::snapshot_stat(&env.data_root, &env.state_watch_roots()) {
            Ok(after) => {
                out.changed_states = saves::changed_stat(&before, &after)
                    .iter()
                    .map(|r| leaf(r).to_string())
                    .filter(|n| !env.state_ignored(n))
                    .collect();
                state.attribute_states(rom.rom_id, &env.profile.id, &out.changed_states);
            }
            Err(e) => note_once(&mut out.local_notes, state_folder_note(&e)),
        }
    }
    if let Err(e) = state.save(state_path) {
        note_once(&mut out.local_notes, records_note(&e));
    }

    let play = PlaySession {
        rom_id: rom.rom_id,
        save_slot: Some(SLOT.to_string()),
        start_time: saves::iso(run.started),
        end_time: saves::iso(run.ended.max(run.started + Duration::from_secs(1))),
        duration_ms: run.elapsed.as_millis() as u64,
    };
    let round = Folded::from(cx.sync_game(state, rom, env, Some(play)).await);
    out.push = round.saves;
    out.push_error = round.saves_error;
    out.state_push = round.states;
    // A state push that failed replaces what the pull said about states; one that went well leaves it.
    if round.states_error.is_some() {
        out.state_error = round.states_error;
    }
    if let Err(e) = state.save(state_path) {
        note_once(&mut out.local_notes, records_note(&e));
    }
    out
}

/// pull → run → push, for callers that can hold `state` for the whole session (the CLI).
/// `before_launch` runs once the pull is done, just before the emulator starts.
pub async fn play(cx: &SyncCtx<'_>, state: &mut State, state_path: &Path, rom: &LocalRom, env: &EmuEnv, cmd: Command, before_launch: impl FnOnce()) -> Result<PlayOutcome> {
    let pre = pre_play(cx, state, state_path, rom, env).await;
    before_launch();
    let run = run_emulator(cmd, &env.profile.name).await?;
    Ok(post_play(cx, state, state_path, rom, env, pre, &run).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::TransferReport;

    fn outcome() -> PlayOutcome {
        PlayOutcome {
            pull: None,
            pull_error: None,
            push: None,
            push_error: None,
            state_pull: None,
            state_push: None,
            state_error: None,
            exit_code: Some(0),
            elapsed: Duration::from_secs(5),
            changed_states: vec![],
            local_notes: vec![],
        }
    }

    #[test]
    fn a_session_that_went_well_has_nothing_to_tell_the_player() {
        assert!(outcome().notes().is_empty());
    }

    #[test]
    fn each_failure_has_a_note_and_the_notes_come_in_the_order_things_happened() {
        let out = PlayOutcome { pull_error: Some("no route".into()), push_error: Some("timed out".into()), state_error: Some("too big".into()), ..outcome() };
        let notes = out.notes();
        assert_eq!(notes.len(), 3);
        assert!(notes[0].starts_with("Couldn't sync before launch") && notes[0].ends_with("no route"), "{notes:?}");
        assert!(notes[1].starts_with("Couldn't upload saves: timed out"), "{notes:?}");
        assert!(notes[2].starts_with("Save states weren't synced: too big"), "{notes:?}");
    }

    #[test]
    fn what_went_wrong_with_the_records_comes_after_the_syncs_notes() {
        let out = PlayOutcome { push_error: Some("timed out".into()), local_notes: vec!["no records".into()], ..outcome() };
        let notes = out.notes();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].starts_with("Couldn't upload saves") && notes[1] == "no records", "{notes:?}");
    }

    #[test]
    fn a_note_that_is_already_there_is_not_added_again() {
        let mut notes = vec![];
        note_once(&mut notes, "a".into());
        note_once(&mut notes, "b".into());
        note_once(&mut notes, "a".into());
        assert_eq!(notes, ["a", "b"]);
    }

    #[test]
    fn the_pull_and_the_push_are_totalled_per_kind() {
        let up = |n: &str| TransferReport { uploaded: vec![n.into()], ..Default::default() };
        let out = PlayOutcome { pull: Some(up("a.srm")), push: Some(up("b.srm")), state_push: Some(up("c.state1")), ..outcome() };
        let (saves, states) = out.reports();
        assert_eq!(saves.uploaded, ["a.srm", "b.srm"]);
        assert_eq!(states.uploaded, ["c.state1"]);
    }

    fn report(uploaded: &str) -> SyncReport {
        SyncReport { uploaded: vec![uploaded.into()], ..Default::default() }
    }

    #[test]
    fn a_failure_is_folded_into_its_message_and_a_success_into_its_report() {
        let f = Folded::from(GameSync { saves: Err(Error::msg("offline")), states: Some(Ok(report("x.state1"))) });
        assert!(f.saves.is_none());
        assert_eq!(f.saves_error.as_deref(), Some("offline"));
        assert_eq!(f.states.map(|r| r.uploaded), Some(vec!["x.state1".to_string()]));
        assert!(f.states_error.is_none());

        let f = Folded::from(GameSync { saves: Ok(report("a.srm")), states: Some(Err(Error::msg("too big"))) });
        assert_eq!(f.saves.map(|r| r.uploaded), Some(vec!["a.srm".to_string()]));
        assert!(f.saves_error.is_none());
        assert!(f.states.is_none());
        assert_eq!(f.states_error.as_deref(), Some("too big"));
    }

    #[test]
    fn states_that_were_not_synced_are_neither_a_report_nor_an_error() {
        let f = Folded::from(GameSync { saves: Ok(SyncReport::default()), states: None });
        assert!(f.states.is_none() && f.states_error.is_none());
    }
}
