use super::*;
use crate::api::types::StateBank;
use crate::neutral;
use crate::report::PendingConflict;
use crate::state::{channel_key, ChannelRecord, DEFAULT_CHANNEL};

const FORMAT_NATIVE: &str = "native";
const FORMAT_NEUTRAL: &str = "neutral";

fn readable_save(plan: &Plan, save: Option<&SnapshotSave>) -> Result<()> {
    let neutral = save.and_then(|s| s.format.as_deref()) == Some(FORMAT_NEUTRAL);
    if neutral && !matches!(plan.kind, Kind::Unit(_)) {
        return Err(Error::msg(format!(
            "the server's save is in Sigil's neutral layout, which this app can't turn into {}'s own save yet \
             (a newer version of this app may); it was left alone, and this device's save was not sent over it",
            plan.label
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hashes {
    pub content: String,
    pub identity: String,
}

impl Hashes {
    pub fn same_save_as(&self, other: &Hashes) -> bool {
        (!self.identity.is_empty() && self.identity == other.identity) || (!self.content.is_empty() && self.content == other.content)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Point {
    pub id: i64,
    pub save: Option<Hashes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Nothing,
    Push { expected: Option<i64>, parent: Option<i64> },
    Download(i64),
    Adopt(i64),
    Conflict(i64),
}

pub(crate) fn changed_since(local: Option<&Hashes>, held: Option<&Point>) -> bool {
    local.is_some_and(|l| held.and_then(|h| h.save.as_ref()).is_none_or(|h| !l.same_save_as(h)))
}

fn is_current(local: Option<&Hashes>, current: &Point) -> bool {
    local.is_some_and(|l| current.save.as_ref().is_some_and(|c| l.same_save_as(c)))
}

pub(crate) fn decide(held: Option<&Point>, current: Option<&Point>, local: Option<&Hashes>) -> Decision {
    let Some(current) = current else {
        return if local.is_some() { Decision::Push { expected: None, parent: held.map(|h| h.id) } } else { Decision::Nothing };
    };
    let Some(held) = held else {
        return match local {
            None => Decision::Download(current.id),
            Some(_) if is_current(local, current) => Decision::Adopt(current.id),
            Some(_) => Decision::Conflict(current.id),
        };
    };
    let dirty = changed_since(local, Some(held));
    if local.is_none() && held.id == current.id && current.save.is_some() {
        Decision::Download(current.id)
    } else if held.id == current.id {
        if dirty {
            Decision::Push { expected: Some(current.id), parent: Some(held.id) }
        } else {
            Decision::Nothing
        }
    } else if is_current(local, current) {
        Decision::Adopt(current.id)
    } else if dirty {
        Decision::Conflict(current.id)
    } else {
        Decision::Download(current.id)
    }
}

pub(crate) const NO_SNAPSHOT: i64 = 0;

pub(crate) fn seed_held(last_synced: &str, current: Option<&Point>, local: Option<&Hashes>) -> Option<Point> {
    let current = current?;
    if last_synced.is_empty() {
        return None;
    }
    if let (Some(l), Some(c)) = (local, current.save.as_ref()) {
        if l.same_save_as(c) {
            return None;
        }
    }
    match &current.save {
        Some(c) if c.content == last_synced => Some(current.clone()),
        _ => Some(Point { id: NO_SNAPSHOT, save: Some(Hashes { content: last_synced.to_string(), identity: String::new() }) }),
    }
}

fn channel_file<'f>(files: &'f [RomFile], launched: Option<&str>) -> Option<&'f RomFile> {
    let games = |f: &&RomFile| f.category.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("game")) && !f.missing_from_fs;
    if let Some(name) = launched {
        if let Some(f) = files.iter().filter(games).find(|f| f.file_name == name) {
            return Some(f);
        }
    }
    let mut candidates: Vec<&RomFile> = files.iter().filter(games).collect();
    candidates.sort_by_key(|f| f.file_name.to_lowercase());
    let is_loader = |f: &&RomFile| matches!(f.file_name.rsplit('.').next().map(str::to_lowercase).as_deref(), Some("cue" | "gdi" | "ccd" | "mds" | "toc"));
    candidates.iter().copied().find(is_loader).or_else(|| candidates.first().copied())
}

fn native_shape(bytes: &[u8]) -> &'static str {
    if !saves::is_zip(bytes) {
        return "SINGLE";
    }
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else { return "SINGLE" };
    let in_folder = (0..zip.len()).any(|i| zip.by_index_raw(i).is_ok_and(|f| saves::entry_label(&f).trim_end_matches('/').contains('/')));
    if in_folder { "FOLDER" } else { "MULTI" }
}

fn moved_location(plan: &Plan) -> Option<String> {
    match &plan.kind {
        Kind::Unit(r) if r.is_relocated() => Some(r.state_key()),
        _ => None,
    }
}

/// The folder RetroArch's save for this game is in, as this sync reads it.
fn retroarch_folder(env: &EmuEnv, plan: &Plan) -> Option<String> {
    env.retroarch.as_ref()?;
    let dir = match &plan.kind {
        Kind::Raw { path, .. } => path.parent()?,
        Kind::Unit(route) => &route.root,
        Kind::Xbox { .. } | Kind::Folder { .. } => return None,
    };
    Some(dir.to_string_lossy().into_owned())
}

/// Whether the save here is read from where the held one was. One found elsewhere (another core's folder, say) is not
/// progress on it, as Argosy treats a save on another memory card. A record from before the folder was kept counts
/// unless its save was exchanged by another emulator or core.
fn held_here(db: &State, rom_id: i64, label: &str, held: &ChannelRecord, folder: Option<&str>) -> bool {
    match held.folder.as_deref() {
        Some(then) => folder == Some(then),
        None => !held.held_content_hash.as_deref().is_some_and(|h| db.exchanged_only_by_another(rom_id, label, h)),
    }
}

fn is_empty_save(s: &SnapshotSave) -> bool {
    s.content_hash.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(&saves::md5_bytes(b"")))
}

fn save_hashes(s: &SnapshotSave) -> Option<Hashes> {
    if is_empty_save(s) {
        return None;
    }
    let content = s.content_hash.clone().filter(|h| !h.is_empty())?;
    Some(Hashes { identity: s.identity_hash.clone().filter(|h| !h.is_empty()).unwrap_or_else(|| content.clone()), content })
}

fn local_hashes(l: &LocalUnit) -> Hashes {
    match &l.kind {
        LocalKind::Unit(u) => Hashes { content: u.content_hash.clone(), identity: u.identity_hash.clone() },
        _ => Hashes { content: l.hash.clone(), identity: l.hash.clone() },
    }
}

fn marked_form(l: &LocalUnit) -> Option<Hashes> {
    let data = l.bytes().ok()?;
    if saves::is_zip(&data) {
        return None;
    }
    let h = unit::content_hash(&hardcore::mark(&data));
    Some(Hashes { identity: h.clone(), content: h })
}

fn disk_hashes(l: &LocalUnit) -> Option<Hashes> {
    let h = unit::content_hash(l.as_on_disk.as_deref()?);
    Some(Hashes { identity: h.clone(), content: h })
}

/// Whether to compare a converted save as it sits on disk. Saves synced before the conversion are on the
/// server in that form, so once the server has moved on, an untouched one must read as unchanged rather
/// than conflict. While the server still holds it, the converted form is what differs, and is pushed.
fn compare_as_on_disk(disk: &Hashes, converted: Option<&Hashes>, held: Option<&Point>, current: Option<&Point>) -> bool {
    let Some(current) = current else { return false };
    let is = |p: Option<&Point>| p.and_then(|p| p.save.as_ref()).is_some_and(|h| h.content == disk.content);
    !is_current(converted, current) && held.is_none_or(|h| h.id != current.id) && (is(held) || is(Some(current)))
}

pub(crate) fn known_form(plain: Hashes, marked: impl FnOnce() -> Option<Hashes>, known: &[&str]) -> (Hashes, bool) {
    if known.contains(&plain.content.as_str()) {
        return (plain, false);
    }
    match marked() {
        Some(m) if known.contains(&m.content.as_str()) => (m, true),
        _ => (plain, false),
    }
}

fn newest_first(c: &Channel) -> String {
    c.current.as_ref().and_then(|s| s.created_at.clone()).unwrap_or_default()
}

/// The channel a game syncs with: the one it synced with last, else the user's own default one.
fn sync_target<'c>(channels: &'c [Channel], stored: Option<&ChannelRecord>) -> Option<&'c Channel> {
    stored
        .and_then(|s| channels.iter().find(|c| c.id == s.channel_id))
        .or_else(|| channels.iter().filter(|c| c.is_own && c.label.eq_ignore_ascii_case(DEFAULT_CHANNEL)).max_by_key(|c| newest_first(c)))
}

/// The save states banked in the current snapshot of the channel this game syncs with.
pub(crate) async fn state_bank(client: &RommClient, db: &State, rom: &LocalRom) -> Result<StateBank> {
    if !client.capabilities().await?.snapshots {
        return Ok(StateBank::new());
    }
    let files = client.rom_files(rom.rom_id).await?;
    let launched = rom.launch_path.file_name().map(|n| n.to_string_lossy().into_owned());
    let Some(file) = channel_file(&files, launched.as_deref()) else { return Ok(StateBank::new()) };
    let channels = client.channels(&[file.id]).await?;
    let stored = db.channels.get(&channel_key(rom.rom_id)).filter(|c| c.rom_file_id == file.id);
    Ok(sync_target(&channels, stored).and_then(|c| c.current.as_ref()).map(|s| s.states.clone()).unwrap_or_default())
}

struct View {
    file_id: i64,
    channel_id: String,
    is_new: bool,
    current: Option<Snapshot>,
    held: Option<ChannelRecord>,
}

#[derive(Clone, Copy)]
enum Why {
    Moved,
    Hardcore,
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::Moved => "the server's save moved on from the one this device built on",
            Why::Hardcore => "the server's save is a hardcore one, and this one wasn't played in hardcore",
        }
    }
}

#[derive(Clone, Copy)]
struct Push {
    expected: Option<i64>,
    parent: Option<i64>,
    hardcore: bool,
    approve_downgrade: bool,
}

struct Divergence<'a> {
    current: Option<&'a Snapshot>,
    local: &'a LocalUnit,
    held_id: Option<i64>,
    hardcore: bool,
    why: Why,
    branched: bool,
}

enum Pushed {
    Done(Box<Snapshot>),
    Moved(Box<PushConflict>),
    Downgrade,
}

impl<'a> Syncer<'a> {
    pub(super) async fn sync_rom_snapshots(&mut self, rom: &LocalRom, env: &EmuEnv, play: Option<PlaySession>) -> Result<SyncReport> {
        let (id, plan) = self.plan_and_claim(rom, env, play.is_some());
        let mut report = SyncReport::default();

        if let Some(p) = &plan {
            match gather_from_state(self.state, rom, &id, p) {
                Err(e) => report.failed.push(format!("{}: {e}", name_base(rom, plan.as_ref()))),
                Ok(local) => {
                    let cx = Cx { rom, env, id: &id, plan: plan.as_ref(), local: local.as_ref(), session_id: 0 };
                    if let Err(e) = self.sync_channel(&cx, p, play.is_some(), &mut report).await {
                        report.failed.push(format!("{}: {e}", name_base(rom, plan.as_ref())));
                    }
                }
            }
        }
        if let Some(p) = play {
            if let Err(e) = self.client.ingest_play_sessions(self.device_id, &[p]).await {
                report.failed.push(play_time_failure(&e));
            }
        }
        Ok(report)
    }

    async fn sync_channel(&mut self, cx: &Cx<'_>, plan: &Plan, in_session: bool, report: &mut SyncReport) -> Result<()> {
        let rom_id = cx.rom.rom_id;
        let files = self.client.rom_files(rom_id).await?;
        let launched = cx.rom.launch_path.file_name().map(|n| n.to_string_lossy().into_owned());
        let file = channel_file(&files, launched.as_deref())
            .ok_or_else(|| Error::msg("RomM lists no game file for this ROM, so its saves have no channel"))?;

        let channels = self.client.channels(&[file.id]).await?;
        let stored = self.state.channels.get(&channel_key(rom_id)).filter(|c| c.rom_file_id == file.id).cloned();
        let location = moved_location(plan);
        let folder = retroarch_folder(cx.env, plan);
        let found = sync_target(&channels, stored.as_ref());
        let view = View {
            file_id: file.id,
            channel_id: found.map_or_else(|| uuid::Uuid::new_v4().to_string(), |c| c.id.clone()),
            is_new: found.is_none(),
            current: found.and_then(|c| c.current.clone()),
            held: stored.filter(|s| {
                found.is_some_and(|c| c.id == s.channel_id) && s.location == location && held_here(self.state, rom_id, &plan.label, s, folder.as_deref())
            }),
        };

        let local = cx.local;
        let local_h = local.map(local_hashes);
        let held = view.held.as_ref().and_then(|h| {
            let content = h.held_content_hash.clone()?;
            Some(Point { id: h.held_snapshot_id?, save: Some(Hashes { identity: h.held_identity_hash.clone().unwrap_or_else(|| content.clone()), content }) })
        });
        let held = held.or_else(|| view.held.as_ref().and_then(|h| h.held_snapshot_id).map(|id| Point { id, save: None }));
        let current = view.current.as_ref().map(|s| Point { id: s.id, save: s.save.as_ref().and_then(save_hashes) });
        let last_synced = self.state.last_synced_hash(rom_id, &plan.label).map(str::to_owned);
        let (local_h, local_marked) = match (local, local_h) {
            (Some(l), Some(plain)) => {
                let known: Vec<&str> = [current.as_ref(), held.as_ref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.save.as_ref().map(|h| h.content.as_str()))
                    .chain(last_synced.as_deref())
                    .collect();
                let (h, marked) = known_form(plain, || marked_form(l), &known);
                (Some(h), marked)
            }
            (_, h) => (h, false),
        };
        let local_h = match local.and_then(disk_hashes) {
            Some(disk) if compare_as_on_disk(&disk, local_h.as_ref(), held.as_ref(), current.as_ref()) => Some(disk),
            _ => local_h,
        };
        let held = held.or_else(|| {
            if location.is_some() || self.state.channels.contains_key(&channel_key(rom_id)) {
                return None;
            }
            seed_held(last_synced.as_deref()?, current.as_ref(), local_h.as_ref())
        });

        let action = decide(held.as_ref(), current.as_ref(), local_h.as_ref());
        tracing::debug!("snapshot sync: rom {rom_id} channel {} held {:?} current {:?} -> {action:?}", view.channel_id, held.as_ref().map(|h| h.id), current.as_ref().map(|c| c.id));

        let dirty = changed_since(local_h.as_ref(), held.as_ref());
        let hardcore = self.push_is_hardcore(rom_id, &plan.label, cx.env, dirty, in_session);
        let held_id = held.as_ref().map(|h| h.id).filter(|id| *id != NO_SNAPSHOT);

        match action {
            Decision::Nothing => {
                if local.is_some() || current.is_some() || held.is_some() {
                    report.unchanged += 1;
                }
                if view.held.is_some() {
                    if let Some(record) = self.state.channels.get_mut(&channel_key(rom_id)) {
                        record.folder = folder;
                    }
                }
                self.commit_sigil(plan, local);
            }
            Decision::Adopt(snapshot_id) => {
                if let Some(cur) = &view.current {
                    self.record(cx, plan, &view, cur, current.as_ref().and_then(|c| c.save.clone()), local_marked);
                }
                if let Err(e) = self.client.snapshot(snapshot_id, self.device_id, true).await {
                    tracing::warn!("couldn't tell the server this device holds snapshot {snapshot_id}: {e}");
                }
                self.commit_sigil(plan, local);
                report.unchanged += 1;
            }
            Decision::Download(_) => {
                let cur = view.current.as_ref().ok_or_else(|| Error::msg("the channel has no current save to take"))?;
                self.apply_snapshot(cx, plan, &view, cur, report).await?
            }
            Decision::Push { expected, parent } => {
                let local = local.ok_or_else(|| Error::msg("nothing to push"))?;
                match self.push_local(cx, plan, &view, local, Push { expected, parent, hardcore, approve_downgrade: false }).await? {
                    Pushed::Done(snap) => self.pushed(cx, plan, &view, local, &snap, report),
                    Pushed::Moved(c) => {
                        let current = c.current.as_ref().or(view.current.as_ref());
                        self.settle(cx, plan, &view, Divergence { current, local, held_id, hardcore, why: Why::Moved, branched: true }, report).await?
                    }
                    Pushed::Downgrade => {
                        let current = view.current.as_ref();
                        self.settle(cx, plan, &view, Divergence { current, local, held_id, hardcore, why: Why::Hardcore, branched: false }, report).await?
                    }
                }
            }
            Decision::Conflict(_) => {
                let local = local.ok_or_else(|| Error::msg("a conflict needs a local save"))?;
                let current = view.current.as_ref();
                self.settle(cx, plan, &view, Divergence { current, local, held_id, hardcore, why: Why::Moved, branched: false }, report).await?;
            }
        }
        Ok(())
    }

    async fn push_local(&mut self, cx: &Cx<'_>, plan: &Plan, view: &View, local: &LocalUnit, push: Push) -> Result<Pushed> {
        let Push { expected, parent, hardcore, approve_downgrade } = push;
        let bytes = local.bytes()?;
        let (shape, format) = match &local.kind {
            LocalKind::Unit(u) => (
                match u.shape {
                    unit::Shape::Single => "SINGLE",
                    unit::Shape::Multi => "MULTI",
                    unit::Shape::Folder => "FOLDER",
                },
                FORMAT_NEUTRAL,
            ),
            _ => (native_shape(&bytes), FORMAT_NATIVE),
        };
        let part_name = match &local.kind {
            LocalKind::Unit(u) => neutral::upload_name(&cx.rom.platform_slug, u.shape, &u.artifact, &local.file_name),
            _ => local.file_name.clone(),
        };
        let content = local_hashes(local).content;
        let (emulator, core) = if cx.env.profile.id == "retroarch" { ("retroarch".to_string(), cx.env.core.clone()) } else { (plan.label.clone(), None) };
        let mut manifest = Manifest {
            rom_file_id: view.file_id,
            channel_id: view.channel_id.clone(),
            label: view.is_new.then(|| DEFAULT_CHANNEL.to_string()),
            expected_current_id: expected,
            parent_snapshot_id: parent,
            save: ManifestSave { hash: content.clone(), shape: shape.into(), format: format.into() },
            is_hardcore: hardcore,
            approve_hardcore_downgrade: approve_downgrade,
            emulator: Some(emulator.chars().take(50).collect()),
            emulator_version: None,
            core: core.map(|c| c.chars().take(50).collect()),
            core_version: None,
        };
        let mut send_save = view.current.as_ref().and_then(|s| s.save.as_ref()).and_then(|s| s.content_hash.as_deref()) != Some(content.as_str());
        for _ in 0..4 {
            let part = send_save.then(|| (part_name.clone(), bytes.clone()));
            match self.client.push_snapshot(self.device_id, &manifest, part).await? {
                PushOutcome::Written { snapshot, .. } => return Ok(Pushed::Done(snapshot)),
                PushOutcome::Conflict(c) => return Ok(Pushed::Moved(c)),
                PushOutcome::HardcoreDowngrade => return Ok(Pushed::Downgrade),
                PushOutcome::Missing(parts) if !send_save && parts.iter().any(|p| p == "save") => send_save = true,
                PushOutcome::Missing(parts) => return Err(Error::msg(format!("the server asked for content this push can't send: {}", parts.join(", ")))),
                PushOutcome::ParentMissing if manifest.parent_snapshot_id.is_some() => manifest.parent_snapshot_id = None,
                PushOutcome::ParentMissing => return Err(Error::msg("the server doesn't know the snapshot this builds on")),
            }
        }
        Err(Error::msg("the server kept asking for more before it would take the save"))
    }

    fn pushed(&mut self, cx: &Cx<'_>, plan: &Plan, view: &View, local: &LocalUnit, snap: &Snapshot, report: &mut SyncReport) {
        self.record(cx, plan, view, snap, Some(local_hashes(local)), false);
        self.commit_sigil(plan, Some(local));
        report.uploaded.push(local.file_name.clone());
    }

    async fn apply_snapshot(&mut self, cx: &Cx<'_>, plan: &Plan, view: &View, listed: &Snapshot, report: &mut SyncReport) -> Result<()> {
        precheck(plan)?;
        readable_save(plan, listed.save.as_ref())?;
        let snap = self.client.snapshot(listed.id, self.device_id, true).await?;
        let Some(save) = snap.save.as_ref().filter(|s| !is_empty_save(s)) else {
            self.record(cx, plan, view, &snap, None, false);
            return Ok(());
        };
        let bytes = self.client.download_snapshot_save(&save.download_path).await?;
        let placed = self.place(cx, plan, &bytes, &save.file_name)?;
        self.record(cx, plan, view, &snap, save_hashes(save), placed.marked);
        report.downloaded.push(placed.name);
        Ok(())
    }

    async fn settle(&mut self, cx: &Cx<'_>, plan: &Plan, view: &View, divergence: Divergence<'_>, report: &mut SyncReport) -> Result<()> {
        let Divergence { current, local, held_id, hardcore, why, branched } = divergence;
        let Some(cur) = current else { return Err(Error::msg("the channel has no current save to settle against")) };
        if matches!(self.policy, ConflictPolicy::KeepBoth | ConflictPolicy::ServerWins) {
            precheck(plan)?;
        }
        match self.policy {
            ConflictPolicy::Ask => {
                report.conflicts.push(PendingConflict {
                    rom_id: cx.rom.rom_id,
                    file_name: local.file_name.clone(),
                    server_updated_at: cur.created_at.clone(),
                    reason: Some(why.text().to_string()),
                });
                Ok(())
            }
            ConflictPolicy::ServerWins => self.apply_snapshot(cx, plan, view, cur, report).await,
            ConflictPolicy::KeepBoth => {
                if !branched {
                    let expected = held_id.filter(|h| *h != cur.id);
                    match self.push_local(cx, plan, view, local, Push { expected, parent: held_id, hardcore, approve_downgrade: false }).await? {
                        Pushed::Done(snap) => {
                            self.pushed(cx, plan, view, local, &snap, report);
                            return Ok(());
                        }
                        Pushed::Moved(_) => {}
                        Pushed::Downgrade => return Err(Error::msg("the server refused to keep this device's save as a branch")),
                    }
                }
                report.archived.push(conflict_archive_name(cx, local));
                self.apply_snapshot(cx, plan, view, cur, report).await
            }
            ConflictPolicy::DeviceWins => {
                match self.push_local(cx, plan, view, local, Push { expected: Some(cur.id), parent: held_id, hardcore, approve_downgrade: true }).await? {
                    Pushed::Done(snap) => {
                        self.pushed(cx, plan, view, local, &snap, report);
                        Ok(())
                    }
                    Pushed::Moved(c) => {
                        report.conflicts.push(PendingConflict {
                            rom_id: cx.rom.rom_id,
                            file_name: local.file_name.clone(),
                            server_updated_at: c.current.and_then(|s| s.created_at),
                            reason: Some(Why::Moved.text().to_string()),
                        });
                        Ok(())
                    }
                    Pushed::Downgrade => Err(Error::msg("the server refused the downgrade it was asked to approve")),
                }
            }
        }
    }

    fn record(&mut self, cx: &Cx<'_>, plan: &Plan, view: &View, snap: &Snapshot, hashes: Option<Hashes>, marked: bool) {
        let held = ChannelRecord {
            channel_id: view.channel_id.clone(),
            rom_file_id: view.file_id,
            held_snapshot_id: Some(snap.id),
            held_content_hash: hashes.as_ref().map(|h| h.content.clone()),
            held_identity_hash: hashes.as_ref().map(|h| h.identity.clone()),
            held_hardcore: snap.is_hardcore || marked,
            pending_hardcore: false,
            location: moved_location(plan),
            folder: retroarch_folder(cx.env, plan),
        };
        let saved = hashes.as_ref().map(|h| (h.content.as_str(), snap.save.as_ref().map(|s| s.id), snap.created_at.clone()));
        self.state.snapshot_held(cx.rom.rom_id, &plan.label, held, saved);
    }

    fn commit_sigil(&mut self, plan: &Plan, local: Option<&LocalUnit>) {
        if let (Kind::Unit(route), Some(LocalUnit { kind: LocalKind::Unit(u), .. })) = (&plan.kind, local) {
            self.state.set_sigil_state(&route.state_key(), &u.state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(c: &str) -> Hashes {
        Hashes { content: c.into(), identity: format!("id-{c}") }
    }
    fn pt(id: i64, c: &str) -> Point {
        Point { id, save: Some(h(c)) }
    }

    fn plan_of(kind: Kind) -> Plan {
        Plan { label: "mgba".into(), kind, content_name: "Game.gba".into() }
    }
    fn save_in(format: Option<&str>) -> SnapshotSave {
        serde_json::from_value(serde_json::json!({"id": 1, "format": format})).unwrap()
    }

    #[test]
    fn only_a_plan_sigil_runs_takes_a_neutral_save() {
        let unit = plan_of(Kind::Unit(crate::unit::Route { layout: "gambatte".into(), platform: "gb".into(), root: PathBuf::new(), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() }));
        let raw = plan_of(Kind::Raw { path: PathBuf::from("Game.srm"), exists: false });
        let xbox = plan_of(Kind::Xbox { image: PathBuf::new(), save_id: String::new(), eeprom: PathBuf::new() });
        let folder = plan_of(Kind::Folder { content: PathBuf::new(), title_id: String::new() });
        let neutral = save_in(Some(FORMAT_NEUTRAL));

        assert!(readable_save(&unit, Some(&neutral)).is_ok(), "Sigil reads its own layout");
        for plan in [&raw, &xbox, &folder] {
            let why = readable_save(plan, Some(&neutral)).unwrap_err().to_string();
            assert!(why.contains("neutral layout") && why.contains("mgba"), "{why}");
        }
    }

    #[test]
    fn a_native_save_or_none_is_never_turned_away() {
        let raw = plan_of(Kind::Raw { path: PathBuf::from("Game.srm"), exists: false });
        for save in [Some(save_in(Some(FORMAT_NATIVE))), Some(save_in(None)), None] {
            assert!(readable_save(&raw, save.as_ref()).is_ok());
        }
    }

    #[test]
    fn an_empty_channel_takes_the_local_save_and_nothing_else() {
        assert_eq!(decide(None, None, Some(&h("a"))), Decision::Push { expected: None, parent: None });
        assert_eq!(decide(None, None, None), Decision::Nothing);
        assert_eq!(decide(Some(&pt(3, "a")), None, Some(&h("a"))), Decision::Push { expected: None, parent: Some(3) });
    }

    #[test]
    fn a_device_that_holds_nothing_downloads_adopts_or_conflicts() {
        let cur = pt(5, "x");
        assert_eq!(decide(None, Some(&cur), None), Decision::Download(5));
        assert_eq!(decide(None, Some(&cur), Some(&h("x"))), Decision::Adopt(5), "same save: no transfer");
        assert_eq!(decide(None, Some(&cur), Some(&h("y"))), Decision::Conflict(5), "a different save on each side");
    }

    #[test]
    fn a_save_found_equal_by_identity_alone_is_the_same_save() {
        let cur = Point { id: 5, save: Some(Hashes { content: "c1".into(), identity: "same".into() }) };
        let local = Hashes { content: "c2".into(), identity: "same".into() };
        assert_eq!(decide(None, Some(&cur), Some(&local)), Decision::Adopt(5));
    }

    #[test]
    fn an_empty_identity_matches_nothing() {
        let a = Hashes { content: "c1".into(), identity: String::new() };
        let b = Hashes { content: "c2".into(), identity: String::new() };
        assert!(!a.same_save_as(&b));
    }

    #[test]
    fn nothing_is_inferred_without_a_last_synced_save_or_a_current() {
        let cur = pt(5, "x");
        assert_eq!(seed_held("", Some(&cur), Some(&h("y"))), None, "the older engine never exchanged anything");
        assert_eq!(seed_held("x", None, Some(&h("y"))), None, "an empty channel has nothing to compare with");
    }

    #[test]
    fn a_local_save_that_already_is_the_current_is_left_to_be_adopted() {
        let cur = pt(6, "new");
        assert_eq!(seed_held("old", Some(&cur), Some(&h("new"))), None);
        assert_eq!(decide(None, Some(&cur), Some(&h("new"))), Decision::Adopt(6));
    }

    #[test]
    fn a_channel_still_on_the_last_synced_save_is_held_as_the_current() {
        let cur = pt(5, "old");
        assert_eq!(seed_held("old", Some(&cur), Some(&h("mine"))), Some(cur.clone()));
        assert_eq!(seed_held("old", Some(&cur), None), Some(cur));
    }

    #[test]
    fn a_channel_that_moved_on_is_held_as_an_earlier_snapshot_that_cant_be_named() {
        let held = seed_held("old", Some(&pt(6, "new")), Some(&h("mine"))).unwrap();
        assert_eq!(held.id, NO_SNAPSHOT);
        let kept = held.save.unwrap();
        assert_eq!((kept.content.as_str(), kept.identity.as_str()), ("old", ""));
        let states_only = Point { id: 7, save: None };
        assert_eq!(seed_held("old", Some(&states_only), Some(&h("mine"))).unwrap().id, NO_SNAPSHOT);
    }

    #[test]
    fn the_stand_in_id_is_never_a_real_snapshot() {
        assert_eq!(NO_SNAPSHOT, 0);
        let held = seed_held("old", Some(&pt(1, "new")), Some(&h("mine"))).unwrap();
        assert_ne!(held.id, 1);
    }

    #[test]
    fn what_the_seed_changes_in_the_first_snapshot_sync_of_an_upgraded_device() {
        let seeded = |last: &str, cur: &Point, local: Option<&Hashes>| seed_held(last, Some(cur), local);

        let cur = pt(5, "old");
        let mine = h("mine");
        assert_eq!(decide(seeded("old", &cur, Some(&mine)).as_ref(), Some(&cur), Some(&mine)), Decision::Push { expected: Some(5), parent: Some(5) });
        assert_eq!(decide(seeded("old", &cur, Some(&h("old"))).as_ref(), Some(&cur), Some(&h("old"))), Decision::Adopt(5));

        let cur = pt(6, "new");
        assert_eq!(decide(seeded("old", &cur, Some(&h("old"))).as_ref(), Some(&cur), Some(&h("old"))), Decision::Download(6));
        assert_eq!(decide(seeded("old", &cur, Some(&mine)).as_ref(), Some(&cur), Some(&mine)), Decision::Conflict(6));
        assert_eq!(decide(seeded("old", &cur, None).as_ref(), Some(&cur), None), Decision::Download(6));

        assert_eq!(decide(None, Some(&pt(5, "old")), Some(&mine)), Decision::Conflict(5));
        assert_eq!(decide(None, Some(&cur), Some(&h("old"))), Decision::Conflict(6));
    }

    #[test]
    fn a_converted_save_synced_as_it_sits_on_disk_is_not_a_conflict() {
        let point = |id, c: &str| Point { id, save: Some(Hashes { content: c.into(), identity: c.into() }) };
        let hashes = |c: &str| Hashes { content: c.into(), identity: c.into() };
        let (disk, converted) = (hashes("retail"), hashes("hakux"));
        let (held, moved) = (point(5, "retail"), point(6, "theirs"));

        // The server moved on and the device didn't touch its save: take the server's.
        assert!(compare_as_on_disk(&disk, Some(&converted), Some(&held), Some(&moved)));
        assert_eq!(decide(Some(&held), Some(&moved), Some(&disk)), Decision::Download(6));
        // The server still holds the old form: the converted one is what differs, and is pushed.
        assert!(!compare_as_on_disk(&disk, Some(&converted), Some(&held), Some(&held)));
        assert_eq!(decide(Some(&held), Some(&held), Some(&converted)), Decision::Push { expected: Some(5), parent: Some(5) });
        // A change made here and there is still a conflict.
        assert!(!compare_as_on_disk(&hashes("played"), Some(&converted), Some(&held), Some(&moved)));
    }

    fn hs(c: &str) -> Hashes {
        Hashes { content: c.into(), identity: c.into() }
    }

    fn local_bytes(data: &[u8]) -> LocalUnit {
        LocalUnit {
            emulator: "x".into(),
            slot: "default".into(),
            file_name: "g.srm".into(),
            kind: LocalKind::Bytes(data.to_vec()),
            size: data.len() as u64,
            modified: std::time::SystemTime::UNIX_EPOCH,
            hash: unit::content_hash(data),
            changed: false,
            marked: false,
            as_on_disk: None,
        }
    }

    #[test]
    fn a_save_known_by_its_own_hash_is_measured_by_it_and_the_marked_form_is_never_made() {
        let (h, marked) = known_form(hs("plain"), || panic!("the marked form isn't needed"), &["plain", "other"]);
        assert_eq!((h.content.as_str(), marked), ("plain", false));
    }

    #[test]
    fn a_save_known_only_with_its_marker_is_that_save_and_a_hardcore_one() {
        let (h, marked) = known_form(hs("plain"), || Some(hs("with-marker")), &["with-marker"]);
        assert_eq!((h.content.as_str(), marked), ("with-marker", true));
    }

    #[test]
    fn a_save_known_by_neither_form_stays_as_it_is() {
        let (h, marked) = known_form(hs("plain"), || Some(hs("with-marker")), &["something-else"]);
        assert_eq!((h.content.as_str(), marked), ("plain", false));
        let (h, marked) = known_form(hs("plain"), || None, &["with-marker"]);
        assert_eq!((h.content.as_str(), marked), ("plain", false));
    }

    #[test]
    fn the_marked_form_is_the_hash_romm_gives_the_save_with_the_marker_after_it() {
        let l = local_bytes(b"SAVE");
        let m = marked_form(&l).unwrap();
        assert_eq!(m.content, unit::content_hash(&hardcore::mark(b"SAVE")));
        assert_ne!(m.content, l.hash, "the marker is part of what a plain file's hash covers");
        assert_eq!(m.identity, m.content);
    }

    #[test]
    fn a_zip_has_no_marked_form() {
        let z = zip_of(&["a.sav", "b.rtc"]);
        assert!(marked_form(&local_bytes(&z)).is_none());
        assert_eq!(unit::content_hash(&hardcore::mark(&z)), unit::content_hash(&z));
    }

    #[test]
    fn holding_the_current_pushes_only_what_changed() {
        let held = pt(5, "a");
        let cur = pt(5, "a");
        assert_eq!(decide(Some(&held), Some(&cur), Some(&h("a"))), Decision::Nothing);
        assert_eq!(decide(Some(&held), Some(&cur), Some(&h("b"))), Decision::Push { expected: Some(5), parent: Some(5) });
    }

    #[test]
    fn a_cleared_save_folder_is_refilled_not_pushed_as_empty() {
        assert_eq!(decide(Some(&pt(5, "a")), Some(&pt(5, "a")), None), Decision::Download(5));
        assert_eq!(decide(Some(&pt(4, "a")), Some(&pt(5, "b")), None), Decision::Download(5));
    }

    #[test]
    fn a_channel_that_moved_on_is_downloaded_unless_this_device_changed_too() {
        let held = pt(4, "a");
        let cur = pt(5, "b");
        assert_eq!(decide(Some(&held), Some(&cur), Some(&h("a"))), Decision::Download(5), "unchanged here: follow the server");
        assert_eq!(decide(Some(&held), Some(&cur), Some(&h("c"))), Decision::Conflict(5), "changed here too");
    }

    #[test]
    fn a_local_save_that_already_is_the_current_is_adopted_whatever_the_device_held() {
        let cur = pt(5, "b");
        assert_eq!(decide(Some(&pt(4, "a")), Some(&cur), Some(&h("b"))), Decision::Adopt(5));
        assert_eq!(decide(Some(&Point { id: 4, save: None }), Some(&cur), Some(&h("b"))), Decision::Adopt(5));
        assert_eq!(decide(Some(&pt(4, "b")), Some(&cur), Some(&h("b"))), Decision::Adopt(5));
        assert_eq!(decide(Some(&pt(4, "a")), Some(&cur), Some(&h("c"))), Decision::Conflict(5));
        assert_eq!(decide(Some(&pt(4, "a")), Some(&cur), Some(&h("a"))), Decision::Download(5));
    }

    #[test]
    fn a_held_snapshot_with_no_hashes_on_record_counts_the_local_save_as_changed() {
        let held = Point { id: 5, save: None };
        assert_eq!(decide(Some(&held), Some(&pt(5, "a")), Some(&h("a"))), Decision::Push { expected: Some(5), parent: Some(5) });
    }

    fn file(id: i64, name: &str, category: Option<&str>, missing: bool) -> RomFile {
        RomFile { id, rom_id: 1, file_name: name.into(), file_size_bytes: 0, md5_hash: None, category: category.map(Into::into), missing_from_fs: missing }
    }

    #[test]
    fn the_file_launched_is_the_one_when_romm_lists_it() {
        let files = [file(1, "Game (Disc 1).cue", None, false), file(2, "Game (Disc 1).bin", None, false)];
        assert_eq!(channel_file(&files, Some("Game (Disc 1).bin")).map(|f| f.id), Some(2));
    }

    #[test]
    fn without_a_match_a_disc_sets_loader_comes_before_its_tracks() {
        let files = [file(1, "a track.bin", None, false), file(2, "Game.cue", None, false), file(3, "Another.bin", None, false)];
        assert_eq!(channel_file(&files, None).map(|f| f.id), Some(2));
        assert_eq!(channel_file(&files, Some("not a file")).map(|f| f.id), Some(2));
    }

    #[test]
    fn without_a_loader_the_first_game_file_by_name_is_it() {
        let files = [file(1, "b.iso", None, false), file(2, "A.iso", None, false)];
        assert_eq!(channel_file(&files, None).map(|f| f.id), Some(2));
    }

    #[test]
    fn only_game_files_still_on_disk_can_carry_a_channel() {
        let files = [file(1, "Update.cue", Some("update"), false), file(2, "Gone.iso", Some("game"), true), file(3, "Game.iso", Some("GAME"), false), file(4, "Manual.pdf", Some("manual"), false)];
        assert_eq!(channel_file(&files, None).map(|f| f.id), Some(3));
        assert_eq!(channel_file(&files, Some("Gone.iso")).map(|f| f.id), Some(3), "a launched file the server lost doesn't count");
        assert!(channel_file(&[file(1, "x.pdf", Some("manual"), false)], None).is_none());
        assert!(channel_file(&[], None).is_none());
    }

    fn zip_of(names: &[&str]) -> Vec<u8> {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for n in names {
                w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(b"x").unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn a_plain_file_is_single_a_flat_zip_multi_and_a_zip_of_folders_a_folder() {
        assert_eq!(native_shape(b"SRAM"), "SINGLE");
        assert_eq!(native_shape(&zip_of(&["a.bin", "b.bin"])), "MULTI");
        assert_eq!(native_shape(&zip_of(&["SAVE1/a.bin", "SAVE1/b.bin"])), "FOLDER");
        assert_eq!(native_shape(&zip_of(&["a.bin", "SAVE1/b.bin"])), "FOLDER");
    }

    #[test]
    fn what_the_server_names_of_a_save_is_what_decides_on() {
        let s = |c: Option<&str>, i: Option<&str>| SnapshotSave { id: 1, file_name: String::new(), file_size_bytes: 0, content_hash: c.map(Into::into), identity_hash: i.map(Into::into), shape: None, format: None, download_path: String::new() };
        assert_eq!(save_hashes(&s(Some("c"), Some("i"))), Some(Hashes { content: "c".into(), identity: "i".into() }));
        assert_eq!(save_hashes(&s(Some("c"), None)), Some(Hashes { content: "c".into(), identity: "c".into() }), "no identity: the content stands for it");
        assert_eq!(save_hashes(&s(None, Some("i"))), None, "no content hash, nothing to compare");
    }
}
