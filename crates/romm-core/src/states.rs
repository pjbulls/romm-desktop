use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::api::types::{StateBank, StateInfo};
use crate::api::{RommClient, StateUpload};
use crate::argosy_states::{self, Candidate, Here, Step};
use crate::error::{Error, Result};
use crate::profiles::SaveMode;
use crate::report::{PendingConflict, TransferReport};
use crate::retroarch;
use crate::saves::{self, backup_file, conflict_name, md5_file, mtime_ns, CONFLICT_MARK};
use crate::state::{save_key, state_key, IncomingState, LocalRom, State, StateRecord};
use crate::sync::{snapshots, ConflictPolicy, EmuEnv};

#[derive(Debug, Clone)]
pub struct StateOptions {
    pub max_bytes: u64,
    pub device_id: Option<String>,
}

impl Default for StateOptions {
    fn default() -> Self {
        StateOptions { max_bytes: 512 * 1024 * 1024, device_id: None }
    }
}

pub type StateReport = TransferReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    Unchanged,
    Upload,
    Update,
    Download,
    Verify,
    Conflict,
    Forget,
}

fn server_holds(s: &StateInfo, hash: &str) -> bool {
    s.content_hash.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(hash))
}

fn server_changed(s: &StateInfo, b: &StateRecord) -> bool {
    match s.content_hash.as_deref() {
        Some(now) if !b.server_hash.is_empty() => !now.eq_ignore_ascii_case(&b.server_hash),
        Some(now) if now.eq_ignore_ascii_case(&b.local_hash) => false,
        _ => s.updated_at != b.server_updated_at || s.file_size_bytes != b.server_size,
    }
}

pub fn plan(local_hash: Option<&str>, server: Option<&StateInfo>, base: Option<&StateRecord>) -> Plan {
    match (local_hash, server, base) {
        (None, None, _) => Plan::Unchanged,
        (Some(_), None, None) => Plan::Upload,
        (Some(l), None, Some(b)) => {
            if l == b.local_hash {
                Plan::Forget
            } else {
                Plan::Upload
            }
        }
        (None, Some(_), None) => Plan::Download,
        (None, Some(s), Some(b)) => {
            if server_changed(s, b) {
                Plan::Download
            } else {
                Plan::Unchanged
            }
        }
        (Some(_), Some(_), None) => Plan::Verify,
        (Some(l), Some(s), Some(b)) => match (l != b.local_hash, server_changed(s, b)) {
            (false, false) => Plan::Unchanged,
            (true, false) => Plan::Update,
            (false, true) => Plan::Download,
            (true, true) => Plan::Conflict,
        },
    }
}

fn refused_by_channel(e: &Error) -> bool {
    matches!(e, Error::Status { status: 409, body, .. } if body.to_ascii_lowercase().contains("sync channel"))
}

impl EmuEnv {
    pub fn states_dir(&self) -> Option<PathBuf> {
        let rule = self.profile.states.as_ref()?;
        match rule.mode {
            SaveMode::Stem => self.retroarch.as_ref().map(|l| l.states.clone()),
            SaveMode::Diff => rule.dir.as_ref().map(|d| self.data_root.join(d)),
            SaveMode::Hdd | SaveMode::Folder => None,
        }
    }

    pub fn state_watch_roots(&self) -> Vec<String> {
        match &self.profile.states {
            Some(r) if r.mode == SaveMode::Diff => r.dir.clone().into_iter().collect(),
            _ => vec![],
        }
    }

    pub fn state_ignored(&self, name: &str) -> bool {
        let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        self.profile.states.as_ref().is_some_and(|r| r.ignore_extensions.iter().any(|i| i.eq_ignore_ascii_case(&ext)))
    }

    fn core_for(&self, rom: &LocalRom) -> String {
        self.core.clone().or_else(|| retroarch::default_core(&rom.platform_slug).map(str::to_string)).unwrap_or_default()
    }

    fn state_destination(&self, rom: &LocalRom, name: &str) -> Result<PathBuf> {
        if let Some(l) = &self.retroarch {
            let core = self.core_for(rom);
            let dir = retroarch::state_dir(l, &core, &rom.launch_path);
            // Sorted by core alone, a folder RetroArch has already made for this core is where it looks.
            let unplaceable = l.sort_states_by_content || (l.sort_states_by_core == Some(true) && (core.is_empty() || !dir.is_dir()));
            if unplaceable {
                return Err(Error::msg(
                    "RetroArch sorts save states into subfolders, so a new state can't be placed correctly. \
                     Save a state with this core once so that its folder exists, or turn off Settings → Directory → \
                     Sort Save States into Folders",
                ));
            }
            return Ok(dir.join(name));
        }
        let dir = self.states_dir().ok_or_else(|| Error::msg("this emulator has no save-state folder"))?;
        Ok(dir.join(name))
    }
}

pub fn local_states(env: &EmuEnv, rom: &LocalRom, db: &State) -> BTreeMap<String, PathBuf> {
    let Some(rule) = env.profile.states.as_ref() else { return BTreeMap::new() };
    match rule.mode {
        SaveMode::Stem => env
            .retroarch
            .as_ref()
            .map(|l| {
                let dir = retroarch::state_dir(l, &env.core_for(rom), &rom.launch_path);
                retroarch::find_state_files(&dir, &rom.stem)
                    .into_iter()
                    .filter(|(name, path)| !left_behind(path, db.states.get(&state_key(rom.rom_id, &env.profile.id, name))))
                    .collect()
            })
            .unwrap_or_default(),
        SaveMode::Diff => {
            let (Some(dir), Some(names)) = (env.states_dir(), db.state_names.get(&save_key(rom.rom_id, &env.profile.id)))
            else {
                return BTreeMap::new();
            };
            names.iter().filter(|n| dir.join(n).is_file()).map(|n| (n.clone(), dir.join(n))).collect()
        }
        SaveMode::Hdd | SaveMode::Folder => BTreeMap::new(),
    }
}

/// Whether the state at `path` was left behind in a folder that wasn't in use at the last sync: it isn't in the folder
/// synced, differs from that state and is older. It is not sent over the newer one.
fn left_behind(path: &Path, base: Option<&StateRecord>) -> bool {
    let Some(b) = base.filter(|b| !b.local_hash.is_empty()) else { return false };
    if b.folder.as_deref().is_some_and(|f| path.parent() == Some(Path::new(f))) {
        return false;
    }
    let older = std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|m| mtime_ns(m) < b.local_mtime_ns);
    older && md5_file(path).is_ok_and(|h| h != b.local_hash)
}

fn folder_of(path: &Path) -> Option<String> {
    path.parent().map(|d| d.to_string_lossy().into_owned())
}

struct Hashed {
    folder: Option<String>,
    hash: String,
    size: u64,
    mtime_ns: u128,
}

#[derive(Clone, Copy)]
struct LocalState<'a> {
    name: &'a str,
    path: &'a Path,
    hashed: &'a Hashed,
}

fn hash_local(path: &Path, base: Option<&StateRecord>) -> Result<Hashed> {
    let meta = std::fs::metadata(path)?;
    let (size, mt) = (meta.len(), mtime_ns(meta.modified()?));
    if let Some(b) = base {
        if !b.local_hash.is_empty() && b.local_size == size && b.local_mtime_ns == mt {
            return Ok(Hashed { folder: folder_of(path), hash: b.local_hash.clone(), size, mtime_ns: mt });
        }
    }
    Ok(Hashed { folder: folder_of(path), hash: md5_file(path)?, size, mtime_ns: mt })
}

struct Ctx<'a> {
    client: &'a RommClient,
    backup_dir: &'a Path,
    rom: &'a LocalRom,
    env: &'a EmuEnv,
    policy: ConflictPolicy,
    opts: &'a StateOptions,
    emu: String,
}

#[derive(Default)]
struct ServerStates {
    ours: BTreeMap<String, StateInfo>,
    others: BTreeMap<String, StateInfo>,
    /// Argosy's state for each slot that has one, under the slot's name here. RetroArch only.
    argosy: BTreeMap<String, Candidate>,
    bank_unread: Option<String>,
}

impl ServerStates {
    fn collision(&self, name: &str) -> Option<&StateInfo> {
        self.others.get(name).filter(|s| !s.is_channel_managed() && !self.ours.contains_key(name))
    }
}

fn collision_conflict(rom: &LocalRom, name: &str, other: &StateInfo) -> PendingConflict {
    let from = other.emulator.as_deref().map_or_else(|| "another source".to_string(), |e| format!("'{e}'"));
    PendingConflict {
        rom_id: rom.rom_id,
        file_name: name.to_string(),
        server_updated_at: Some(other.updated_at.clone()).filter(|u| !u.is_empty()),
        reason: Some(format!(
            "RomM already holds a state called {name} from {from}, and uploading this one would replace it. Rename or remove one of them"
        )),
    }
}

async fn server_states(client: &RommClient, db: &State, rom: &LocalRom, env: &EmuEnv) -> Result<ServerStates> {
    let mut out = ServerStates::default();
    let emu = env.profile.id.as_str();
    let mut all = client.list_states(rom.rom_id).await?;
    all.retain(|s| !s.missing_from_fs && !s.file_name.contains(CONFLICT_MARK));
    if let Some(core) = env.retroarch.as_ref().and(env.core.as_deref()) {
        // Only a game with states from a channel can have any in a bank, so only then is the channel asked for.
        let bank = if all.iter().any(StateInfo::is_channel_managed) {
            snapshots::state_bank(client, db, rom).await.unwrap_or_else(|e| {
                out.bank_unread = Some(e.to_string());
                StateBank::new()
            })
        } else {
            StateBank::new()
        };
        out.argosy = argosy_states::candidates(&all, &bank, core, &rom.stem);
    }
    for s in all {
        let side = if s.emulator.as_deref() == Some(emu) { &mut out.ours } else { &mut out.others };
        side.insert(s.file_name.clone(), s);
    }
    Ok(out)
}

pub async fn sync_states(
    client: &RommClient,
    db: &mut State,
    backup_dir: &Path,
    rom: &LocalRom,
    env: &EmuEnv,
    policy: ConflictPolicy,
    opts: &StateOptions,
) -> Result<StateReport> {
    let mut report = StateReport::default();
    if env.profile.states.is_none() {
        return Ok(report);
    }
    let emu = env.profile.id.clone();
    let server = server_states(client, db, rom, env).await?;
    if let Some(why) = &server.bank_unread {
        report.failed.push(format!("Argosy's save states on RomM couldn't be read: {why}"));
    }
    let locals = local_states(env, rom, db);
    let names: BTreeSet<String> = server.ours.keys().chain(locals.keys()).chain(server.argosy.keys()).cloned().collect();

    let ctx = Ctx { client, backup_dir, rom, env, policy, opts, emu };
    for name in names {
        match take_from_argosy(&ctx, db, &name, locals.get(&name), server.ours.get(&name), server.argosy.get(&name), &mut report).await {
            Ok(true) => continue,
            Ok(false) if !locals.contains_key(&name) && !server.ours.contains_key(&name) => continue,
            Ok(false) => {}
            Err(e) => {
                report.failed.push(format!("{name}: {e}"));
                continue;
            }
        }
        if let (true, Some(other)) = (locals.contains_key(&name), server.collision(&name)) {
            report.conflicts.push(collision_conflict(rom, &name, other));
            continue;
        }
        if let Err(e) = sync_one(&ctx, db, &name, locals.get(&name), server.ours.get(&name), &mut report).await {
            report.failed.push(format!("{name}: {e}"));
        }
    }
    Ok(report)
}

async fn sync_one(
    ctx: &Ctx<'_>,
    db: &mut State,
    name: &str,
    local: Option<&PathBuf>,
    server: Option<&StateInfo>,
    report: &mut StateReport,
) -> Result<()> {
    if saves::safe_component(name).is_none() {
        return Err(Error::msg(format!("the server gave an unsafe state file name ({name:?}); it was ignored")));
    }
    let key = state_key(ctx.rom.rom_id, &ctx.emu, name);
    let base = db.states.get(&key).cloned();
    let hashed = local.map(|p| hash_local(p, base.as_ref())).transpose()?;
    let p = plan(hashed.as_ref().map(|h| h.hash.as_str()), server, base.as_ref());

    match p {
        Plan::Unchanged | Plan::Forget => {
            if let (Some(record), Some(h)) = (db.states.get_mut(&key), hashed.as_ref()) {
                if record.local_hash == h.hash {
                    record.folder.clone_from(&h.folder);
                }
            }
            report.unchanged += 1;
        }
        Plan::Upload | Plan::Update => {
            let (path, h) = (local.expect("plan implies local"), hashed.as_ref().expect("plan implies local"));
            if p == Plan::Update && server.is_some_and(StateInfo::is_channel_managed) {
                report.managed.push(name.to_string());
                return Ok(());
            }
            let existing = if p == Plan::Update { server.map(|s| s.id) } else { None };
            upload(ctx, db, &LocalState { name, path, hashed: h }, existing, None, report).await?;
        }
        Plan::Download => {
            let s = server.expect("plan implies server");
            let here = local.zip(hashed.as_ref()).map(|(p, h)| (p.as_path(), h));
            adopt_server(ctx, db, name, s, here, None, report).await?;
        }
        Plan::Verify => {
            let (path, h, s) = (local.expect("local"), hashed.as_ref().expect("local"), server.expect("server"));
            if s.file_size_bytes > ctx.opts.max_bytes {
                report.skipped.push(name.to_string());
                return Ok(());
            }
            let tmp = temp_path(path);
            ctx.client.download_state(s.id, &tmp, &mut |_, _| {}).await?;
            if md5_file(&tmp)? == h.hash {
                let _ = std::fs::remove_file(&tmp);
                record(db, &key, s, h);
                report.unchanged += 1;
            } else {
                resolve_conflict(ctx, db, &LocalState { name, path, hashed: h }, s, Some(tmp), report).await?;
            }
        }
        Plan::Conflict => {
            let (path, h, s) = (local.expect("local"), hashed.as_ref().expect("local"), server.expect("server"));
            resolve_conflict(ctx, db, &LocalState { name, path, hashed: h }, s, None, report).await?;
        }
    }
    Ok(())
}

fn here<'a>(hashed: Option<&'a Hashed>, modified: &'a str) -> Option<Here<'a>> {
    hashed.map(|h| Here { hash: &h.hash, modified })
}

fn modified_of(path: Option<&PathBuf>) -> Option<String> {
    path.and_then(|p| std::fs::metadata(p).ok()?.modified().ok()).map(saves::iso)
}

/// Remembers that Argosy's state `found` has been looked at, keeping what the slot was last given.
fn note_argosy(db: &mut State, key: &str, found: &Candidate) {
    let local_hash = db.incoming_states.get(key).map(|s| s.local_hash.clone()).unwrap_or_default();
    db.incoming_states.insert(key.to_string(), IncomingState { source: found.source(), written: found.written.clone(), local_hash });
}

/// Deals with what Argosy holds for a slot. `true` when that settles the slot, so the ordinary rules are not applied.
async fn take_from_argosy(
    ctx: &Ctx<'_>,
    db: &mut State,
    name: &str,
    local: Option<&PathBuf>,
    ours: Option<&StateInfo>,
    found: Option<&Candidate>,
    report: &mut StateReport,
) -> Result<bool> {
    let key = state_key(ctx.rom.rom_id, &ctx.emu, name);
    if found.is_none() && !db.incoming_states.contains_key(&key) {
        return Ok(false);
    }
    if saves::safe_component(name).is_none() {
        return Ok(false);
    }
    let base = db.states.get(&key).cloned();
    let hashed = local.map(|p| hash_local(p, base.as_ref())).transpose()?;
    let modified = modified_of(local).unwrap_or_default();
    let step = |db: &State| argosy_states::step(here(hashed.as_ref(), &modified), ours, base.as_ref(), found, db.incoming_states.get(&key));

    let mut next = step(db);
    if let (Step::Stale, Some(found)) = (next, found) {
        note_argosy(db, &key, found);
        next = step(db);
    }
    let slot = local.zip(hashed.as_ref()).map(|(p, h)| (p.as_path(), h));
    match next {
        Step::Pass | Step::Stale => return Ok(false),
        Step::Keep => report.unchanged += 1,
        Step::TakeOurs => adopt_server(ctx, db, name, ours.expect("step implies ours"), slot, None, report).await?,
        Step::Apply => place_argosy_state(ctx, db, name, found.expect("step implies found"), ours, slot, report).await?,
        Step::Conflict => {
            let found = found.expect("step implies found");
            match ctx.policy {
                ConflictPolicy::Ask => report.conflicts.push(PendingConflict {
                    rom_id: ctx.rom.rom_id,
                    file_name: name.to_string(),
                    server_updated_at: Some(found.info.updated_at.clone()).filter(|u| !u.is_empty()),
                    reason: Some("Argosy has a newer state for this slot, and the one here has changed too".into()),
                }),
                ConflictPolicy::DeviceWins => {
                    note_argosy(db, &key, found);
                    return Ok(false);
                }
                ConflictPolicy::ServerWins => place_argosy_state(ctx, db, name, found, ours, slot, report).await?,
                ConflictPolicy::KeepBoth => {
                    let (path, h) = slot.expect("a conflict implies a local state");
                    let archive = conflict_name(name);
                    upload(ctx, db, &LocalState { name, path, hashed: h }, None, Some(&archive), report).await?;
                    if report.skipped.last().map(String::as_str) != Some(name) {
                        place_argosy_state(ctx, db, name, found, ours, slot, report).await?;
                    }
                }
            }
        }
    }
    Ok(true)
}

/// Writes Argosy's state into the slot, keeping a copy of what it replaces. The slot is then not uploaded until
/// something here changes it.
async fn place_argosy_state(
    ctx: &Ctx<'_>,
    db: &mut State,
    name: &str,
    found: &Candidate,
    ours: Option<&StateInfo>,
    local: Option<(&Path, &Hashed)>,
    report: &mut StateReport,
) -> Result<()> {
    if found.info.file_size_bytes > ctx.opts.max_bytes {
        report.skipped.push(name.to_string());
        return Ok(());
    }
    let key = state_key(ctx.rom.rom_id, &ctx.emu, name);
    let target = match local {
        Some((p, _)) => p.to_path_buf(),
        None => ctx.env.state_destination(ctx.rom, name)?,
    };
    let tmp = temp_path(&target);
    ctx.client.download_state(found.info.id, &tmp, &mut |_, _| {}).await?;
    if std::fs::metadata(&tmp)?.len() == 0 {
        let _ = std::fs::remove_file(&tmp);
        note_argosy(db, &key, found);
        report.skipped.push(name.to_string());
        return Ok(());
    }
    if local.map(|(_, here)| md5_file(&tmp).map(|h| h == here.hash)).transpose()? == Some(true) {
        let _ = std::fs::remove_file(&tmp);
        report.unchanged += 1;
    } else {
        if target.is_file() {
            backup_file(&target, &saves::backup_dir_for(ctx.backup_dir, &ctx.emu).join("states"), name)?;
        }
        crate::fsio::rename_durable(&tmp, &target)?;
        report.downloaded.push(name.to_string());
    }
    let h = hash_local(&target, None)?;
    db.incoming_states.insert(key.clone(), IncomingState { source: found.source(), written: found.written.clone(), local_hash: h.hash.clone() });
    match ours {
        Some(ours) => record(db, &key, ours, &h),
        None => {
            db.states.remove(&key);
        }
    }
    Ok(())
}

fn temp_path(target: &Path) -> PathBuf {
    let mut t = target.as_os_str().to_owned();
    t.push(".romm-dl");
    PathBuf::from(t)
}

fn record(db: &mut State, key: &str, s: &StateInfo, h: &Hashed) {
    db.states.insert(
        key.to_string(),
        StateRecord {
            server_id: Some(s.id),
            local_hash: h.hash.clone(),
            server_updated_at: s.updated_at.clone(),
            server_size: s.file_size_bytes,
            server_hash: s.content_hash.clone().unwrap_or_default(),
            local_size: h.size,
            local_mtime_ns: h.mtime_ns,
            folder: h.folder.clone(),
        },
    );
}

async fn upload(
    ctx: &Ctx<'_>,
    db: &mut State,
    local: &LocalState<'_>,
    existing_id: Option<i64>,
    as_name: Option<&str>,
    report: &mut StateReport,
) -> Result<()> {
    let LocalState { name, path, hashed: h } = *local;
    if h.size > ctx.opts.max_bytes {
        report.skipped.push(name.to_string());
        return Ok(());
    }
    let png_path = {
        let mut p = path.as_os_str().to_owned();
        p.push(".png");
        PathBuf::from(p)
    };
    let png = png_path.exists().then_some(png_path);
    let upload_name = as_name.unwrap_or(name);
    let info = match ctx.client
        .upload_state(&StateUpload {
            rom_id: ctx.rom.rom_id,
            emulator: &ctx.emu,
            existing_id,
            name: upload_name,
            path,
            screenshot: png.as_deref(),
            device_id: ctx.opts.device_id.as_deref(),
        })
        .await
    {
        Ok(info) => info,
        Err(e) if as_name.is_none() && refused_by_channel(&e) => {
            report.managed.push(name.to_string());
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    match as_name {
        Some(archive) => report.archived.push(archive.to_string()),
        None => {
            record(db, &state_key(ctx.rom.rom_id, &ctx.emu, name), &info, h);
            report.uploaded.push(name.to_string());
        }
    }
    Ok(())
}

async fn adopt_server(
    ctx: &Ctx<'_>,
    db: &mut State,
    name: &str,
    s: &StateInfo,
    local: Option<(&Path, &Hashed)>,
    already_downloaded: Option<PathBuf>,
    report: &mut StateReport,
) -> Result<()> {
    let target = match local {
        Some((p, _)) => p.to_path_buf(),
        None => ctx.env.state_destination(ctx.rom, name)?,
    };
    if already_downloaded.is_none() && s.file_size_bytes > ctx.opts.max_bytes {
        report.skipped.push(name.to_string());
        return Ok(());
    }
    let tmp = match already_downloaded {
        Some(t) => t,
        None => {
            let t = temp_path(&target);
            ctx.client.download_state(s.id, &t, &mut |_, _| {}).await?;
            t
        }
    };
    if let Some((_, here)) = local {
        if md5_file(&tmp)? == here.hash {
            let _ = std::fs::remove_file(&tmp);
            record(db, &state_key(ctx.rom.rom_id, &ctx.emu, name), s, here);
            report.unchanged += 1;
            return Ok(());
        }
    }
    if target.is_file() {
        let dir = saves::backup_dir_for(ctx.backup_dir, &ctx.emu).join("states");
        backup_file(&target, &dir, name)?;
    }
    crate::fsio::rename_durable(&tmp, &target)?;
    let h = hash_local(&target, None)?;
    record(db, &state_key(ctx.rom.rom_id, &ctx.emu, name), s, &h);
    if ctx.env.save_mode_for_states() == Some(SaveMode::Diff) {
        db.attribute_states(ctx.rom.rom_id, &ctx.emu, &[name.to_string()]);
    }
    report.downloaded.push(name.to_string());
    Ok(())
}

async fn resolve_conflict(
    ctx: &Ctx<'_>,
    db: &mut State,
    local: &LocalState<'_>,
    s: &StateInfo,
    downloaded: Option<PathBuf>,
    report: &mut StateReport,
) -> Result<()> {
    let LocalState { name, path, hashed: h } = *local;
    let discard = |t: &Option<PathBuf>| {
        if let Some(t) = t {
            let _ = std::fs::remove_file(t);
        }
    };
    if server_holds(s, &h.hash) {
        discard(&downloaded);
        record(db, &state_key(ctx.rom.rom_id, &ctx.emu, name), s, h);
        report.unchanged += 1;
        return Ok(());
    }
    match ctx.policy {
        ConflictPolicy::Ask => {
            discard(&downloaded);
            report.conflicts.push(PendingConflict {
                rom_id: ctx.rom.rom_id,
                file_name: name.to_string(),
                server_updated_at: Some(s.updated_at.clone()).filter(|u| !u.is_empty()),
                reason: None,
            });
        }
        ConflictPolicy::ServerWins => adopt_server(ctx, db, name, s, Some((path, h)), downloaded, report).await?,
        ConflictPolicy::DeviceWins => {
            discard(&downloaded);
            if s.is_channel_managed() {
                report.managed.push(name.to_string());
                return Ok(());
            }
            upload(ctx, db, local, Some(s.id), None, report).await?;
        }
        ConflictPolicy::KeepBoth => {
            let archive = conflict_name(name);
            if let Err(e) = upload(ctx, db, local, None, Some(&archive), report).await {
                discard(&downloaded);
                return Err(e);
            }
            if report.skipped.last().map(String::as_str) == Some(name) {
                discard(&downloaded);
                return Ok(());
            }
            adopt_server(ctx, db, name, s, Some((path, h)), downloaded, report).await?;
        }
    }
    Ok(())
}

impl EmuEnv {
    fn save_mode_for_states(&self) -> Option<SaveMode> {
        self.profile.states.as_ref().map(|r| r.mode)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateStatus {
    InSync,
    LocalNewer,
    ServerNewer,
    LocalOnly,
    ServerOnly,
    Conflict,
    Unverified,
    Managed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    pub name: String,
    pub local_size: Option<u64>,
    pub local_modified: Option<String>,
    pub server_size: Option<u64>,
    pub server_updated_at: Option<String>,
    pub status: StateStatus,
}

/// How a slot this app holds on both sides is shown.
fn ordinary_status(plan: Plan, server: Option<&StateInfo>) -> StateStatus {
    match plan {
        Plan::Unchanged | Plan::Forget => StateStatus::InSync,
        Plan::Update if server.is_some_and(StateInfo::is_channel_managed) => StateStatus::Managed,
        Plan::Update | Plan::Upload => StateStatus::LocalNewer,
        Plan::Download => StateStatus::ServerNewer,
        Plan::Verify => StateStatus::Unverified,
        Plan::Conflict => StateStatus::Conflict,
    }
}

pub async fn overview(client: Option<&RommClient>, db: &State, rom: &LocalRom, env: &EmuEnv) -> Result<Vec<StateView>> {
    if env.profile.states.is_none() {
        return Ok(vec![]);
    }
    let emu = env.profile.id.clone();
    let server = match client {
        Some(c) => server_states(c, db, rom, env).await?,
        None => ServerStates::default(),
    };
    let locals = local_states(env, rom, db);
    let names: BTreeSet<String> = server.ours.keys().chain(locals.keys()).chain(server.argosy.keys()).cloned().collect();
    let mut out = Vec::new();
    for name in names {
        let key = state_key(rom.rom_id, &emu, &name);
        let base = db.states.get(&key);
        let local = locals.get(&name);
        let hashed = local.map(|p| hash_local(p, base)).transpose()?;
        let srv = server.ours.get(&name);
        let found = server.argosy.get(&name);
        let modified = modified_of(local).unwrap_or_default();
        let local_here = here(hashed.as_ref(), &modified);
        let seen = db.incoming_states.get(&key).filter(|_| client.is_some());
        let argosy = match argosy_states::step(local_here, srv, base, found, seen) {
            Step::Stale => argosy_states::holding(local_here, srv, base, seen),
            step => step,
        };
        // Argosy's state is shown for a slot that would take it, or has a real disagreement with it.
        let shown = found.filter(|_| matches!(argosy, Step::Apply | Step::Conflict)).map(|f| &f.info);
        if local.is_none() && srv.is_none() && shown.is_none() {
            continue;
        }
        let status = match argosy {
            Step::Apply if local.is_none() => StateStatus::ServerOnly,
            Step::Apply | Step::TakeOurs => StateStatus::ServerNewer,
            Step::Conflict => StateStatus::Conflict,
            Step::Keep => StateStatus::InSync,
            Step::Stale | Step::Pass => match (local.is_some(), client.is_some() && srv.is_some()) {
                (true, false) if server.collision(&name).is_some() => StateStatus::Conflict,
                (true, false) => StateStatus::LocalOnly,
                (false, _) => StateStatus::ServerOnly,
                (true, true) => ordinary_status(plan(hashed.as_ref().map(|h| h.hash.as_str()), srv, base), srv),
            },
        };
        let local_modified = modified_of(local);
        let srv = shown.or(srv);
        out.push(StateView {
            name,
            local_size: hashed.as_ref().map(|h| h.size),
            local_modified,
            server_size: srv.map(|s| s.file_size_bytes),
            server_updated_at: srv.map(|s| s.updated_at.clone()),
            status,
        });
    }
    Ok(out)
}

pub async fn overview_or_local(client: Option<&RommClient>, db: &State, rom: &LocalRom, env: &EmuEnv) -> Result<(Vec<StateView>, Option<String>)> {
    match overview(client, db, rom, env).await {
        Ok(views) => Ok((views, None)),
        Err(e) => Ok((overview(None, db, rom, env).await?, Some(e.to_string()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srv(updated: &str, size: u64) -> StateInfo {
        StateInfo { id: 1, rom_id: 7, file_name: "x".into(), file_size_bytes: size, emulator: Some("e".into()), updated_at: updated.into(), missing_from_fs: false, channel_id: None, content_hash: None }
    }
    fn base(hash: &str, updated: &str, size: u64) -> StateRecord {
        StateRecord { server_id: Some(1), local_hash: hash.into(), server_updated_at: updated.into(), server_size: size, ..Default::default() }
    }

    #[test]
    fn a_state_view_is_sent_under_the_names_the_page_reads() {
        let v = StateView { name: "a.state".into(), local_size: Some(1), local_modified: None, server_size: Some(2), server_updated_at: Some("t".into()), status: StateStatus::LocalNewer };
        let json = serde_json::to_value(&v).unwrap();
        let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["localModified", "localSize", "name", "serverSize", "serverUpdatedAt", "status"]);
        assert_eq!(json["status"], "local_newer");
    }

    #[test]
    fn decision_table() {
        let s = srv("t1", 10);
        let b = base("h1", "t1", 10);
        assert_eq!(plan(Some("h1"), None, None), Plan::Upload);
        assert_eq!(plan(None, Some(&s), None), Plan::Download);
        assert_eq!(plan(Some("h1"), Some(&s), None), Plan::Verify);
        assert_eq!(plan(Some("h1"), Some(&s), Some(&b)), Plan::Unchanged);
        assert_eq!(plan(Some("h2"), Some(&s), Some(&b)), Plan::Update, "only local changed");
        assert_eq!(plan(Some("h1"), Some(&srv("t2", 10)), Some(&b)), Plan::Download, "server updated_at moved");
        assert_eq!(plan(Some("h1"), Some(&srv("t1", 11)), Some(&b)), Plan::Download, "server size moved");
        assert_eq!(plan(Some("h2"), Some(&srv("t2", 10)), Some(&b)), Plan::Conflict, "both changed");
        assert_eq!(plan(None, Some(&s), Some(&b)), Plan::Unchanged);
        assert_eq!(plan(None, Some(&srv("t2", 10)), Some(&b)), Plan::Download);
        assert_eq!(plan(Some("h1"), None, Some(&b)), Plan::Forget);
        assert_eq!(plan(Some("h2"), None, Some(&b)), Plan::Upload);
        assert_eq!(plan(None, None, Some(&b)), Plan::Unchanged);
    }

    fn hashed(mut s: StateInfo, hash: &str) -> StateInfo {
        s.content_hash = Some(hash.into());
        s
    }
    fn base_with_hash(local: &str, server_hash: &str) -> StateRecord {
        StateRecord { server_hash: server_hash.into(), ..base(local, "t1", 10) }
    }

    #[test]
    fn a_moved_updated_at_is_not_a_change_when_the_hash_says_so() {
        let b = base_with_hash("h1", "H1");
        let pruned = hashed(srv("t-prune", 10), "H1");
        assert_eq!(plan(Some("h1"), Some(&pruned), Some(&b)), Plan::Unchanged, "was a download of the same bytes");
        assert_eq!(plan(Some("h2"), Some(&pruned), Some(&b)), Plan::Update, "was a conflict over a change only here");
        assert_eq!(plan(None, Some(&pruned), Some(&b)), Plan::Unchanged, "was a state the user deleted, brought back");
        assert_eq!(plan(Some("h1"), Some(&hashed(srv("t-prune", 10), "h1")), Some(&b)), Plan::Unchanged);
    }

    #[test]
    fn a_different_hash_is_a_change_even_when_updated_at_and_size_are_not() {
        let b = base_with_hash("h1", "H1");
        let edited = hashed(srv("t1", 10), "H2");
        assert_eq!(plan(Some("h1"), Some(&edited), Some(&b)), Plan::Download);
        assert_eq!(plan(Some("h2"), Some(&edited), Some(&b)), Plan::Conflict);
    }

    #[test]
    fn a_baseline_from_before_the_hash_is_judged_by_the_bytes_it_synced() {
        let b = base("h1", "t1", 10);
        assert_eq!(plan(None, Some(&hashed(srv("t-prune", 10), "h1")), Some(&b)), Plan::Unchanged);
        assert_eq!(plan(Some("h1"), Some(&hashed(srv("t1", 10), "other")), Some(&b)), Plan::Unchanged);
        assert_eq!(plan(Some("h1"), Some(&hashed(srv("t2", 10), "other")), Some(&b)), Plan::Download);
    }

    #[test]
    fn a_state_with_no_hash_is_judged_as_it_always_was() {
        let b = base_with_hash("h1", "H1");
        assert_eq!(plan(Some("h1"), Some(&srv("t1", 10)), Some(&b)), Plan::Unchanged);
        assert_eq!(plan(Some("h1"), Some(&srv("t2", 10)), Some(&b)), Plan::Download);
        assert_eq!(plan(Some("h1"), Some(&srv("t1", 11)), Some(&b)), Plan::Download);
    }

    #[test]
    fn stat_cache_skips_rehash_only_when_unchanged() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.state");
        std::fs::write(&p, "hello").unwrap();
        let first = hash_local(&p, None).unwrap();
        let b = StateRecord { local_hash: "CACHED".into(), local_size: first.size, local_mtime_ns: first.mtime_ns, ..Default::default() };
        assert_eq!(hash_local(&p, Some(&b)).unwrap().hash, "CACHED", "unchanged stat reuses the cached hash");
        std::fs::write(&p, "hello!!").unwrap();
        assert_ne!(hash_local(&p, Some(&b)).unwrap().hash, "CACHED", "changed file is rehashed");
    }
}
