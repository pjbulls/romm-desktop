use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::api::types::StateInfo;
use crate::api::RommClient;
use crate::error::{Error, Result};
use crate::profiles::SaveMode;
use crate::report::{PendingConflict, TransferReport};
use crate::retroarch;
use crate::saves::{self, backup_file, conflict_name, md5_file, mtime_ns, CONFLICT_MARK};
use crate::state::{save_key, state_key, LocalRom, State, StateRecord};
use crate::sync::{ConflictPolicy, EmuEnv};

#[derive(Debug, Clone)]
pub struct StateOptions {
    pub max_bytes: u64,
}

impl Default for StateOptions {
    fn default() -> Self {
        StateOptions { max_bytes: 512 * 1024 * 1024 }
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

    fn state_destination(&self, name: &str) -> Result<PathBuf> {
        if let Some(l) = &self.retroarch {
            if l.sort_states_by_core || l.sort_states_by_content {
                return Err(Error::msg(
                    "RetroArch sorts save states into subfolders, so a new state can't be placed correctly. \
                     Turn off Settings → Directory → Sort Save States into Folders, or play the game once to create it",
                ));
            }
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
            .map(|l| retroarch::find_state_files(l, &rom.stem).into_iter().collect())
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

struct Hashed {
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
            return Ok(Hashed { hash: b.local_hash.clone(), size, mtime_ns: mt });
        }
    }
    Ok(Hashed { hash: md5_file(path)?, size, mtime_ns: mt })
}

struct Ctx<'a> {
    client: &'a RommClient,
    backup_dir: &'a Path,
    rom: &'a LocalRom,
    env: &'a EmuEnv,
    policy: ConflictPolicy,
    opts: &'a StateOptions,
    emu: String,
    device_id: Option<&'a str>,
}

#[derive(Default)]
struct ServerStates {
    ours: BTreeMap<String, StateInfo>,
    others: BTreeMap<String, StateInfo>,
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

async fn server_states(client: &RommClient, rom: &LocalRom, emu: &str) -> Result<ServerStates> {
    let mut out = ServerStates::default();
    for s in client.list_states(rom.rom_id).await? {
        if s.missing_from_fs || s.file_name.contains(CONFLICT_MARK) {
            continue;
        }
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
    sync_states_for_device(client, None, db, backup_dir, rom, env, policy, opts).await
}

pub async fn sync_states_for_device(
    client: &RommClient,
    device_id: Option<&str>,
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
    let server = server_states(client, rom, &emu).await?;
    let locals = local_states(env, rom, db);
    let names: BTreeSet<String> = server.ours.keys().chain(locals.keys()).cloned().collect();

    let ctx = Ctx { client, backup_dir, rom, env, policy, opts, emu, device_id };
    for name in names {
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
        Plan::Unchanged | Plan::Forget => report.unchanged += 1,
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
    let info = match ctx.client.upload_state(ctx.rom.rom_id, &ctx.emu, existing_id, upload_name, path, png.as_deref(), ctx.device_id).await {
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
        None => ctx.env.state_destination(name)?,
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

pub async fn overview(client: Option<&RommClient>, db: &State, rom: &LocalRom, env: &EmuEnv) -> Result<Vec<StateView>> {
    if env.profile.states.is_none() {
        return Ok(vec![]);
    }
    let emu = env.profile.id.clone();
    let server = match client {
        Some(c) => server_states(c, rom, &emu).await?,
        None => ServerStates::default(),
    };
    let locals = local_states(env, rom, db);
    let names: BTreeSet<String> = server.ours.keys().chain(locals.keys()).cloned().collect();
    let mut out = Vec::new();
    for name in names {
        let base = db.states.get(&state_key(rom.rom_id, &emu, &name));
        let local = locals.get(&name);
        let hashed = local.map(|p| hash_local(p, base)).transpose()?;
        let srv = server.ours.get(&name);
        let status = match (local.is_some(), client.is_some() && srv.is_some()) {
            (true, false) if server.collision(&name).is_some() => StateStatus::Conflict,
            (true, false) => StateStatus::LocalOnly,
            (false, _) => StateStatus::ServerOnly,
            (true, true) => match plan(hashed.as_ref().map(|h| h.hash.as_str()), srv, base) {
                Plan::Unchanged | Plan::Forget => StateStatus::InSync,
                Plan::Update if srv.is_some_and(StateInfo::is_channel_managed) => StateStatus::Managed,
                Plan::Update | Plan::Upload => StateStatus::LocalNewer,
                Plan::Download => StateStatus::ServerNewer,
                Plan::Verify => StateStatus::Unverified,
                Plan::Conflict => StateStatus::Conflict,
            },
        };
        let local_modified = local
            .and_then(|p| std::fs::metadata(p).ok()?.modified().ok())
            .map(crate::saves::iso);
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
