use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::api::types::*;
use crate::api::RommClient;
use crate::error::{Error, Result};
use crate::hardcore;
use crate::profiles::Profile;
use crate::retroarch;
use crate::route::{self, Kind, Plan};
use crate::xenia;
use crate::saves::{self, SLOT};
use crate::state::{save_key, LocalRom, SaveRecord, State};
use crate::unit::{self, Identity};
use crate::xbox;

#[path = "snapshot_sync.rs"]
pub(crate) mod snapshots;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    KeepBoth,
    ServerWins,
    DeviceWins,
    Ask,
}

#[derive(Debug, Clone)]
pub struct EmuEnv {
    pub profile: Profile,
    pub data_root: PathBuf,
    pub retroarch: Option<retroarch::Layout>,
    pub core: Option<String>,
    pub xdg_config: Option<PathBuf>,
}

impl EmuEnv {
    /// A Switch emulator's `prod.keys`, if it has been given one. It lives in the profile's BIOS folder.
    pub fn switch_keys(&self) -> Option<PathBuf> {
        self.profile.platforms.iter().any(|p| p == "switch").then(|| self.bios_dir().ok())?.map(|d| d.join("prod.keys")).filter(|k| k.is_file())
    }
}

pub fn identity_for(state: &mut State, rom: &LocalRom, prod_keys: Option<&Path>) -> Identity {
    let id = read_identity(cached_identity(state, rom), rom, prod_keys);
    let found = !id.title_id.is_empty() || !id.save_id.is_empty() || id.features != 0 || !id.n64_md5.is_empty();
    if found {
        if let Some(r) = state.roms.get_mut(&rom.rom_id) {
            r.identity = Some(id.clone());
        }
    }
    id
}

/// The cached identity, or a fresh read where there is none. An Xbox game identified before its signing key
/// was kept is read again, but a disc that can't be read must not cost the id read from it before.
fn read_identity(cached: Option<Identity>, rom: &LocalRom, prod_keys: Option<&Path>) -> Identity {
    let stale = |id: &Identity| id.platform == "xbox" && id.xbox_signature_key.is_empty();
    match cached {
        Some(id) if !stale(&id) => id,
        cached => {
            let fresh = unit::identify_with_keys(&rom.launch_path, &rom.platform_slug, prod_keys);
            cached.filter(|_| !fresh.has_id()).unwrap_or(fresh)
        }
    }
}

fn cached_identity(state: &State, rom: &LocalRom) -> Option<Identity> {
    let id = state.roms.get(&rom.rom_id)?.identity.as_ref()?;
    (id.source == rom.launch_path.to_string_lossy() && id.platform == unit::platform_slug(&rom.platform_slug)).then(|| id.clone())
}

#[derive(Debug, Clone)]
pub enum LocalKind {
    Raw(PathBuf),
    Unit(unit::Unit),
    Bytes(Vec<u8>),
    Folder(xenia::Collected),
}

#[derive(Debug, Clone)]
pub struct LocalUnit {
    pub emulator: String,
    pub slot: String,
    pub file_name: String,
    pub kind: LocalKind,
    pub size: u64,
    pub modified: SystemTime,
    pub hash: String,
    pub changed: bool,
    pub marked: bool,
    /// The bytes as they are on this device, when the server is given another form of them: an xemu
    /// save is re-signed for hakuX on the way out (see `xbox::seal`).
    pub as_on_disk: Option<Vec<u8>>,
}

impl LocalUnit {
    fn data(&self) -> Result<Cow<'_, [u8]>> {
        Ok(match &self.kind {
            LocalKind::Raw(p) => Cow::Owned(std::fs::read(p)?),
            LocalKind::Unit(u) => Cow::Borrowed(&u.data),
            LocalKind::Bytes(b) => Cow::Borrowed(b),
            LocalKind::Folder(c) => Cow::Borrowed(&c.data),
        })
    }

    pub fn bytes(&self) -> Result<Vec<u8>> {
        Ok(self.data()?.into_owned())
    }

    pub fn upload_bytes(&self) -> Result<Vec<u8>> {
        let bytes = self.bytes()?;
        Ok(if self.marked { hardcore::mark(&bytes) } else { bytes })
    }

    fn set_marked(&mut self, marked: bool) -> Result<()> {
        if !marked || self.marked {
            return Ok(());
        }
        let data = self.data()?;
        if !saves::is_zip(&data) {
            self.hash = unit::content_hash(&hardcore::mark(&data));
        }
        self.size += hardcore::MARKER_LEN as u64;
        self.marked = true;
        Ok(())
    }

    fn backup_to(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let dest = saves::unused_path(dir, &self.file_name);
        match &self.as_on_disk {
            Some(bytes) => std::fs::write(dest, bytes)?,
            None => std::fs::write(dest, self.upload_bytes()?)?,
        }
        Ok(())
    }

    fn detail(&self) -> Option<String> {
        let n = match &self.kind {
            LocalKind::Raw(_) | LocalKind::Bytes(_) => return None,
            LocalKind::Folder(c) => c.files,
            LocalKind::Unit(u) => {
                if u.shape == unit::Shape::Single {
                    return None;
                }
                let mut z = zip::ZipArchive::new(std::io::Cursor::new(&u.data)).ok()?;
                (0..z.len()).filter(|i| z.by_index(*i).is_ok_and(|f| !f.name_raw().ends_with(b"/"))).count()
            }
        };
        Some(format!("{n} file{}", if n == 1 { "" } else { "s" }))
    }
}

pub fn gather(rom: &LocalRom, id: &Identity, plan: &Plan, rec: Option<&SaveRecord>, sigil_state: Option<&[u8]>) -> Result<Option<LocalUnit>> {
    let last = rec.and_then(|r| r.last_hash.as_deref());
    match &plan.kind {
        Kind::Raw { path, exists } => {
            if !*exists {
                return Ok(None);
            }
            let meta = std::fs::metadata(path)?;
            if holds_no_save(&rom.platform_slug, path, meta.len())? {
                return Ok(None);
            }
            let hash = saves::md5_file(path)?;
            let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let unchanged = last == Some(hash.as_str())
                || match (rec.is_some_and(|r| r.hardcore), last) {
                    (true, Some(l)) => l == unit::content_hash(&hardcore::mark(&std::fs::read(path)?)),
                    _ => false,
                };
            Ok(Some(LocalUnit {
                emulator: plan.label.clone(),
                slot: SLOT.into(),
                file_name: upload_name(&rom.stem, &ext),
                size: meta.len(),
                modified: meta.modified()?,
                changed: !unchanged,
                hash,
                marked: false,
                as_on_disk: None,
                kind: LocalKind::Raw(path.clone()),
            }))
        }
        Kind::Xbox { image, save_id, eeprom } => {
            if !saves::is_title_id(save_id) {
                return Err(Error::msg(format!(
                    "can't tell which game \"{}\" is: no Xbox title id could be read from the ROM, so its save can't be found in xemu's disk image. \
                     The ROM needs to be an XISO (or a bare default.xbe)",
                    rom.stem
                )));
            }
            if let Some(why) = xbox::image_in_use(image) {
                return Err(Error::msg(format!(
                    "xemu's hard disk image {} is in use ({why}), so its saves were not read. Close xemu and sync again",
                    image.display()
                )));
            }
            let mut hdd = xbox::FileHdd::open(image)
                .map_err(|e| Error::msg(format!("reading xemu's hard disk image {}: {e}", image.display())))?;
            if hdd.device().is_dirty() {
                return Err(Error::msg(format!(
                    "xemu's hard disk image {} is marked as in use (xemu is running, or it did not close cleanly), so its saves were not read. \
                     Close xemu (if it crashed, start it and close it once) and sync again",
                    image.display()
                )));
            }
            let Some(save) = hdd.export_save(save_id)? else { return Ok(None) };
            let (data, as_on_disk) = match xbox_keys(rom, id, eeprom) {
                Some(keys) => {
                    let out = xbox::seal::resign_zip(&save.zip, &keys.xemu, &keys.hakux)?;
                    if !out.unaccounted.is_empty() {
                        tracing::debug!("{}: no signature found over {:?}; sent as they are", rom.stem, out.unaccounted);
                    }
                    if out.changed {
                        (out.zip, Some(save.zip))
                    } else {
                        (out.zip, None)
                    }
                }
                None => (save.zip, None),
            };
            let hash = unit::content_hash(&data);
            // Saves synced before they were re-signed were recorded as they sit on disk.
            let synced_as_on_disk = as_on_disk.as_deref().is_some_and(|b| last == Some(unit::content_hash(b).as_str()));
            Ok(Some(LocalUnit {
                emulator: plan.label.clone(),
                slot: SLOT.into(),
                file_name: upload_name(&rom.stem, "zip"),
                size: data.len() as u64,
                modified: match save.modified {
                    Some(t) => t,
                    None => std::fs::metadata(image)?.modified()?,
                },
                changed: last != Some(hash.as_str()) && !synced_as_on_disk,
                hash,
                marked: false,
                as_on_disk,
                kind: LocalKind::Bytes(data),
            }))
        }
        Kind::Unit(route) => {
            save_folders_present(route)?;
            ensure_identified(route, id, rom)?;
            let Some(u) = unit::collect(route, id, &plan.content_name, sigil_state)? else { return Ok(None) };
            let modified = unit::newest_mtime(route, id, &plan.content_name).unwrap_or_else(SystemTime::now);
            Ok(Some(LocalUnit {
                emulator: plan.label.clone(),
                slot: SLOT.into(),
                file_name: unit_upload_name(&rom.stem, &u),
                size: u.data.len() as u64,
                modified,
                hash: u.content_hash.clone(),
                changed: u.changed || rec.is_some_and(|r| r.dirty),
                marked: false,
                as_on_disk: None,
                kind: LocalKind::Unit(u),
            }))
        }
        Kind::Folder { content, title_id } => {
            let title_id = ensure_title_id(title_id, &name_base(rom, Some(plan)))?;
            let Some(dir) = xenia::find_save_dir(content, title_id) else { return Ok(None) };
            let Some(c) = xenia::collect(&dir)? else { return Ok(None) };
            Ok(Some(LocalUnit {
                emulator: plan.label.clone(),
                slot: SLOT.into(),
                file_name: upload_name(&name_base(rom, Some(plan)), "zip"),
                size: c.data.len() as u64,
                modified: c.modified,
                changed: last != Some(c.content_hash.as_str()),
                hash: c.content_hash.clone(),
                marked: false,
                as_on_disk: None,
                kind: LocalKind::Folder(c),
            }))
        }
    }
}

/// Whether a plain save file is an untouched chip: empty, or erased to `0xFF` on the cartridge systems where
/// Sigil (and so Argosy) reads that as no save. Uploaded, it would replace a real one.
fn holds_no_save(romm_platform: &str, path: &Path, len: u64) -> Result<bool> {
    if len == 0 {
        return Ok(true);
    }
    if !matches!(unit::platform_slug(romm_platform).as_str(), "gb" | "gbc" | "gba" | "nds" | "genesis") {
        return Ok(false);
    }
    Ok(std::fs::read(path)?.iter().all(|b| *b == 0xFF))
}

fn xbox_keys(rom: &LocalRom, id: &Identity, eeprom: &Path) -> Option<xbox::seal::Keys> {
    let keys = xbox::seal::Keys::new(&id.xbox_signature_key, eeprom);
    match &keys {
        None => tracing::warn!("{}: no signing key could be read from the disc, so its save isn't re-signed", rom.stem),
        Some(k) if k.xemu.hd.is_none() => tracing::warn!(
            "{}: {} couldn't be read, so console-locked signatures aren't converted",
            rom.stem,
            eeprom.display()
        ),
        Some(_) => {}
    }
    keys
}

fn gather_from_state(state: &State, rom: &LocalRom, id: &Identity, plan: &Plan) -> Result<Option<LocalUnit>> {
    let rec = state.saves.get(&save_key(rom.rom_id, &plan.label));
    let blob = match &plan.kind {
        Kind::Unit(r) => state.sigil_state(&r.state_key()),
        Kind::Raw { .. } | Kind::Xbox { .. } | Kind::Folder { .. } => None,
    };
    gather(rom, id, plan, rec, blob.as_deref())
}

fn new_unowned(previous: Option<&[String]>, now: &[String]) -> Vec<String> {
    match previous {
        None => Vec::new(),
        Some(before) => now.iter().filter(|n| !before.contains(n)).cloned().collect(),
    }
}

fn ensure_identified(route: &unit::Route, id: &Identity, rom: &LocalRom) -> Result<()> {
    if unit::needs_game_id(&route.platform) && !id.has_id() {
        if route.platform == "switch" {
            return Err(Error::msg(format!(
                "can't tell which game \"{}\" is, so its saves can't be located. Put your prod.keys in the emulator's keys folder, \
                 or name the file with its title id (like \"Game [0100000000010000].nsp\")",
                rom.stem
            )));
        }
        return Err(Error::msg(format!(
            "can't tell which game \"{}\" is: no game id could be read from the ROM or its file name, so its saves can't be located. \
             Naming the file with its id (like \"Daxter [ULUS10064].iso\") is enough",
            rom.stem
        )));
    }
    Ok(())
}

/// A Switch emulator only has somewhere to put a save once it has made a user, and Ryubing once it has a save index.
/// An archive Sigil can't place is refused the same way, so the advice is only given while one of those is missing.
fn restore_error(route: &unit::Route, e: unit::UnitError) -> Error {
    let unready = match route.layout.as_str() {
        "eden" => route.profile.is_none(),
        "ryujinx" => route.profile.is_none() || !route.root.join("bis/system/save/8000000000000000/0/imkvdb.arc").is_file(),
        _ => false,
    };
    if unready && e.kind == unit::ErrorKind::NoTarget {
        return Error::msg(format!("{e}. Run the game once in the emulator and save, then sync again"));
    }
    e.into()
}

fn ensure_title_id<'a>(title_id: &'a str, game: &str) -> Result<&'a str> {
    if title_id.is_empty() {
        return Err(Error::msg(format!(
            "can't tell which Xbox 360 game \"{}\" is: its title id could not be read from the ROM, so its saves can't be located. \
             Xenia's saves are found by title id, which is read from default.xex, an .xex file, a disc image (.iso) or a .zar; \
             a Games on Demand or STFS package can't be identified",
            game
        )));
    }
    Ok(title_id)
}

pub(crate) fn play_time_failure(e: &Error) -> String {
    if e.status() == Some(403) {
        "play time wasn't recorded: RomM refused it (403), so the API token probably lacks the roms.user.write scope \
         (add it to the token under Client API Tokens, then connect again)"
            .to_string()
    } else {
        format!("reporting play time: {e}")
    }
}

fn name_base(rom: &LocalRom, plan: Option<&Plan>) -> String {
    if matches!(plan.map(|p| &p.kind), Some(Kind::Folder { .. })) && rom.path.is_dir() {
        if let Some(n) = rom.path.file_name() {
            return n.to_string_lossy().into_owned();
        }
    }
    rom.stem.clone()
}

fn unit_upload_name(stem: &str, u: &unit::Unit) -> String {
    if u.shape == unit::Shape::Single && crate::neutral::names_a_place(&u.artifact) {
        return u.artifact.clone();
    }
    upload_name(stem, &u.extension())
}

fn upload_name(stem: &str, ext: &str) -> String {
    if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    }
}

/// The name a device's save is archived under when both copies are kept: the game's name marked
/// as a conflict, with the extension of the local file.
fn conflict_archive_name(cx: &Cx<'_>, local: &LocalUnit) -> String {
    let ext = Path::new(&local.file_name).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    upload_name(&saves::conflict_name(&name_base(cx.rom, cx.plan)), &ext)
}

fn reported(local: &LocalUnit, rec: Option<&SaveRecord>) -> (String, String) {
    if let Some(last) = rec.and_then(|r| r.last_hash.clone()).filter(|_| !local.changed) {
        let when = rec.and_then(|r| r.server_updated_at.clone()).unwrap_or_else(|| saves::iso(local.modified));
        return (last, when);
    }
    (local.hash.clone(), saves::iso(local.modified))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveStatus {
    Synced,
    Modified,
    NeverSynced,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SaveView {
    pub name: String,
    pub size: u64,
    pub modified: Option<String>,
    pub detail: Option<String>,
    pub status: SaveStatus,
}

pub fn saves_overview(env: &EmuEnv, rom: &LocalRom, db: &State) -> Result<Vec<SaveView>> {
    let id = read_identity(cached_identity(db, rom), rom, env.switch_keys().as_deref());
    let Some(plan) = route::plan(env, rom, &id) else { return Ok(vec![]) };
    let Some(local) = gather_from_state(db, rom, &id, &plan)? else { return Ok(vec![]) };
    let status = match db.saves.get(&save_key(rom.rom_id, &plan.label)).and_then(|r| r.last_hash.as_deref()) {
        None => SaveStatus::NeverSynced,
        Some(_) if local.changed => SaveStatus::Modified,
        Some(_) => SaveStatus::Synced,
    };
    Ok(vec![SaveView { detail: local.detail(), name: local.file_name, size: local.size, modified: Some(saves::iso(local.modified)), status }])
}

pub use crate::report::PendingConflict;

pub type SyncReport = crate::report::TransferReport;

pub struct Syncer<'a> {
    pub client: &'a RommClient,
    pub device_id: &'a str,
    pub state: &'a mut State,
    pub backup_dir: PathBuf,
    pub policy: ConflictPolicy,
}

pub(crate) struct Cx<'x> {
    pub(crate) rom: &'x LocalRom,
    pub(crate) env: &'x EmuEnv,
    pub(crate) id: &'x Identity,
    pub(crate) plan: Option<&'x Plan>,
    pub(crate) local: Option<&'x LocalUnit>,
    pub(crate) session_id: i64,
}

struct LegacyBundle<'a> {
    save_id: i64,
    bytes: &'a [u8],
    hash: &'a str,
}

pub(crate) struct Placed {
    pub(crate) name: String,
    pub(crate) marked: bool,
}

fn save_folders_present(route: &unit::Route) -> Result<()> {
    if let Some(why) = &route.cards.unclear {
        return Err(Error::msg(why.clone()));
    }
    match route.missing_sd_card() {
        Some(dir) => Err(Error::msg(format!(
            "Azahar is set to keep its SD card in {}, which isn't there, so its saves were left alone. \
             Connect that drive or change the folder in Azahar, then sync again",
            dir.display()
        ))),
        None => match route.missing_moved_folder() {
            Some(dir) => {
                let (emulator, what) = match route.layout.as_str() {
                    "duckstation" => ("DuckStation", "memory cards"),
                    "pcsx2_standalone" => ("PCSX2", "memory cards"),
                    _ => ("Eden", "saves or NAND"),
                };
                Err(Error::msg(format!(
                    "{emulator} is set to keep its {what} in {}, which isn't there, so its saves were left alone. \
                     Connect that drive or change the folder in {emulator}, then sync again",
                    dir.display()
                )))
            }
            None => Ok(()),
        },
    }
}

pub(crate) fn precheck(plan: &Plan) -> Result<()> {
    if let Kind::Unit(route) = &plan.kind {
        save_folders_present(route)?;
    }
    if let Kind::Xbox { image, .. } = &plan.kind {
        xbox::check_writable(image).map_err(|e| Error::msg(format!("the server's save was not applied: {e}. Close xemu and sync again")))?;
    }
    Ok(())
}

impl<'a> Syncer<'a> {
    pub async fn sync_rom(&mut self, rom: &LocalRom, env: &EmuEnv, play: Option<PlaySession>) -> Result<SyncReport> {
        let caps = self.client.capabilities().await;
        if caps.as_ref().is_ok_and(|c| c.snapshots) {
            return self.sync_rom_snapshots(rom, env, play).await;
        }
        let (id, plan) = self.plan_and_claim(rom, env, play.is_some());
        let label = plan.as_ref().map_or_else(|| env.profile.id.clone(), |p| p.label.clone());
        let mut report = SyncReport::default();

        let (mut local, mut unreadable) = match &plan {
            None => (None, None),
            Some(p) => match gather_from_state(self.state, rom, &id, p) {
                Ok(l) => (l, None),
                Err(e) => (None, Some(e)),
            },
        };
        let marking = local.as_mut().map(|l| {
            let marked = self.push_is_hardcore(rom.rom_id, &label, env, l.changed, play.is_some());
            l.set_marked(marked)
        });
        if let Some(Err(e)) = marking {
            unreadable = Some(e);
            local = None;
        }
        if let Some(e) = &unreadable {
            report.failed.push(format!("{}: {e}", name_base(rom, plan.as_ref())));
        }

        if let Err(e) = caps {
            return Err(Error::msg(format!("couldn't tell which save API this RomM server has ({e}), so its saves were left alone")));
        }

        self.retry_confirm(rom.rom_id, &label).await;

        let mut saves_list = Vec::new();
        if let Some(l) = &local {
            let (hash, updated_at) = reported(l, self.state.saves.get(&save_key(rom.rom_id, &label)));
            saves_list.push(NegotiateSave {
                rom_id: rom.rom_id,
                file_name: l.file_name.clone(),
                slot: Some(l.slot.clone()),
                emulator: Some(l.emulator.clone()),
                content_hash: hash,
                updated_at,
                file_size_bytes: l.size,
            });
        }
        let resp = self
            .client
            .negotiate(&NegotiateRequest {
                device_id: self.device_id.to_string(),
                saves: saves_list,
                rom_ids: if unreadable.is_some() { vec![] } else { vec![rom.rom_id] },
                restore_unlisted: false,
                emulators: None,
            })
            .await?;

        let (mut ok, mut bad) = (0u32, 0u32);
        let sent_play_time = play.is_some();
        for op in &resp.operations {
            if op.rom_id != rom.rom_id {
                tracing::debug!("ignoring {:?} for game {} (syncing {}): {}", op.action, op.rom_id, rom.rom_id, op.file_name);
                continue;
            }
            let cx = Cx { rom, env, id: &id, plan: plan.as_ref(), local: local.as_ref(), session_id: resp.session_id };
            match self.apply(op, &cx, &mut report).await {
                Ok(()) => ok += 1,
                Err(e) => {
                    bad += 1;
                    report.failed.push(format!("{}: {e}", op.file_name));
                }
            }
        }
        if let Err(e) = self
            .client
            .complete_session(
                resp.session_id,
                &CompleteRequest { operations_completed: ok, operations_failed: bad, play_sessions: play.into_iter().collect() },
            )
            .await
        {
            report.failed.push(if sent_play_time && e.status() == Some(403) {
                play_time_failure(&e)
            } else {
                format!("completing sync session: {e}")
            });
        }
        Ok(report)
    }

    /// What both engines start from: the identity the ROM is known by and the plan for its saves.
    /// On platforms whose saves aren't tied to one game (Sega CD, Dreamcast, Saturn) it also
    /// claims any saves nobody owns yet, for this ROM when a session just ended.
    fn plan_and_claim(&mut self, rom: &LocalRom, env: &EmuEnv, in_session: bool) -> (Identity, Option<Plan>) {
        let id = identity_for(self.state, rom, env.switch_keys().as_deref());
        let plan = route::plan(env, rom, &id);
        if let Some(p @ Plan { kind: Kind::Unit(route), .. }) = &plan {
            if unit::has_unowned_saves(&route.platform) {
                self.claim_unowned(rom, &id, p, route, in_session);
            }
        }
        (id, plan)
    }

    fn claim_unowned(&mut self, rom: &LocalRom, id: &Identity, plan: &Plan, route: &unit::Route, claim_new: bool) {
        let key = route.state_key();
        let blob = self.state.sigil_state(&key);
        let Ok(first) = unit::collect_claiming(route, id, &plan.content_name, blob.as_deref(), &[]) else { return };
        let fresh = if claim_new { new_unowned(self.state.sigil_unowned.get(&key).map(Vec::as_slice), &first.unowned) } else { Vec::new() };
        if fresh.is_empty() {
            self.state.sigil_unowned.insert(key, first.unowned);
            return;
        }
        match unit::collect_claiming(route, id, &plan.content_name, blob.as_deref(), &fresh) {
            Ok(claimed) => {
                if let Some(u) = &claimed.unit {
                    self.state.set_sigil_state(&key, &u.state);
                }
                self.state.save_record(rom.rom_id, &plan.label).dirty = true;
                self.state.sigil_unowned.insert(key, claimed.unowned);
            }
            Err(e) => {
                tracing::warn!("could not claim {fresh:?} for {}: {e}", rom.stem);
                self.state.sigil_unowned.insert(key, first.unowned);
            }
        }
    }

    async fn apply(&mut self, op: &Operation, cx: &Cx<'_>, report: &mut SyncReport) -> Result<()> {
        match op.action {
            Action::NoOp => {
                report.unchanged += 1;
                if let Some(local) = cx.local {
                    let hash = op.server_content_hash.clone().unwrap_or_else(|| local.hash.clone());
                    self.record_synced(cx, local, &hash, op.save_id, op.server_updated_at.clone());
                }
                Ok(())
            }
            Action::Unknown => Err(Error::msg(
                "the server asked for something this version of the app does not know how to do, so the save was left as it was (a newer version of the app may handle it)",
            )),
            Action::Upload => {
                let local = cx.local.ok_or_else(|| Error::msg("server asked for an upload but nothing is saved locally"))?;
                self.upload(cx, local, Some(SLOT.to_string()), local.file_name.clone(), None, report).await
            }
            Action::Download => {
                let id = op.save_id.ok_or_else(|| Error::msg("download operation without save_id"))?;
                self.download(cx, id, op, report).await
            }
            Action::Conflict => self.resolve_conflict(op, cx, report).await,
            Action::Delete => {
                if let Some(l) = cx.local {
                    match &l.kind {
                        LocalKind::Raw(p) => {
                            saves::backup_file(p, &saves::backup_dir_for(&self.backup_dir, &l.emulator), &l.file_name)?;
                            std::fs::remove_file(p)?;
                        }
                        LocalKind::Unit(_) => {
                            if let Some(Plan { kind: Kind::Unit(r), .. }) = cx.plan {
                                self.state.set_sigil_state(&r.state_key(), &[]);
                            }
                        }
                        LocalKind::Bytes(_) | LocalKind::Folder(_) => {}
                    }
                    self.state.saves.remove(&save_key(cx.rom.rom_id, &l.emulator));
                }
                Ok(())
            }
        }
    }

    /// Sends the local save up. With a `slot` it becomes the live save (and is recorded as
    /// exchanged); without one it is archived under `file_name`. With an `existing` save id the
    /// server's copy is replaced; otherwise a new save is created, and a 409 there is a conflict
    /// to report rather than a failure.
    async fn upload(&mut self, cx: &Cx<'_>, local: &LocalUnit, slot: Option<String>, file_name: String, existing: Option<i64>, report: &mut SyncReport) -> Result<()> {
        let bytes = local.upload_bytes()?;
        let hash = unit::content_hash(&bytes);
        let params = self.upload_params(cx, &local.emulator, slot.clone(), &hash, &file_name);
        match self.client.store_save(existing, &params, bytes).await {
            Ok(saved) => {
                if slot.is_some() {
                    let stored = saved.content_hash.clone().unwrap_or(hash);
                    self.record_synced(cx, local, &stored, Some(saved.id), saved.updated_at.clone());
                    report.uploaded.push(file_name);
                } else {
                    report.archived.push(file_name);
                }
                Ok(())
            }
            Err(e) if existing.is_none() && e.status() == Some(409) => {
                report.conflicts.push(PendingConflict {
                    rom_id: cx.rom.rom_id,
                    file_name,
                    server_updated_at: None,
                    reason: Some("server holds a newer save for this slot".into()),
                });
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    async fn download(&mut self, cx: &Cx<'_>, save_id: i64, op: &Operation, report: &mut SyncReport) -> Result<()> {
        let server_updated_at = op.server_updated_at.clone();
        let plan = cx.plan.ok_or_else(|| Error::msg("this emulator has no save rule"))?;
        precheck(plan)?;
        let bytes = self.client.download_save(save_id, self.device_id, cx.session_id).await?;
        let hash = unit::content_hash(&bytes);
        if let (Kind::Unit(route), true) = (&plan.kind, saves::is_legacy_bundle(&bytes)) {
            self.download_legacy(cx, plan, route, LegacyBundle { save_id, bytes: &bytes, hash: &hash }, report).await?;
            return Ok(());
        }
        let placed = self.place(cx, plan, &bytes, &op.file_name)?;
        self.remember_download(cx, &plan.label, &hash, save_id, server_updated_at, placed.marked);
        report.downloaded.push(placed.name);
        let confirmed = self.confirm(save_id, &hash).await;
        self.state.save_record(cx.rom.rom_id, &plan.label).unconfirmed = !confirmed;
        Ok(())
    }

    /// Tells RomM this device holds a save that is now on disk. A failure doesn't undo the
    /// download, so the caller keeps it for [`Self::retry_confirm`].
    async fn confirm(&self, save_id: i64, hash: &str) -> bool {
        match self.client.confirm_download(save_id, self.device_id, hash).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("could not tell RomM that save {save_id} was downloaded: {e}");
                false
            }
        }
    }

    /// Sends a confirmation an earlier sync could not. Until RomM has it, it refuses this device's
    /// next upload to the slot, so this goes before the negotiation.
    async fn retry_confirm(&mut self, rom_id: i64, label: &str) {
        let Some(rec) = self.state.saves.get(&save_key(rom_id, label)).filter(|r| r.unconfirmed) else { return };
        let (Some(save_id), Some(hash)) = (rec.server_save_id, rec.last_hash.clone()) else { return };
        // RomM records whatever the save holds now, so only confirm it while that is still what
        // was downloaded. Otherwise the negotiation offers the newer version.
        let done = match self.client.save(save_id).await {
            Ok(save) if save.content_hash.as_deref() == Some(hash.as_str()) => self.confirm(save_id, &hash).await,
            Ok(_) => true,
            Err(e) => e.status() == Some(404),
        };
        if done {
            self.state.save_record(rom_id, label).unconfirmed = false;
        }
    }

    pub(crate) fn place(&mut self, cx: &Cx<'_>, plan: &Plan, bytes: &[u8], server_name: &str) -> Result<Placed> {
        let backup = saves::backup_dir_for(&self.backup_dir, &plan.label);
        match &plan.kind {
            Kind::Xbox { image, save_id: title, eeprom } => {
                let (body, marked) = hardcore::split(bytes);
                if !saves::is_zip(body) {
                    return Err(Error::msg("the server's save for this game isn't a zip of its UDATA folder, so it wasn't applied to xemu"));
                }
                // The server holds hakuX's signatures; a save xemu signed earlier passes through unchanged.
                let signed = match xbox_keys(cx.rom, cx.id, eeprom) {
                    Some(keys) => Some(xbox::seal::resign_zip(body, &keys.hakux, &keys.xemu)?.zip),
                    None => None,
                };
                let body = signed.as_deref().unwrap_or(body);
                if let Some(local) = cx.local {
                    local.backup_to(&backup)?;
                }
                xbox::import_save(image, title, body)?;
                Ok(Placed { name: upload_name(&cx.rom.stem, "zip"), marked })
            }
            Kind::Raw { path, exists } => {
                let (body, marked) = hardcore::split(bytes);
                if saves::is_zip(body) {
                    return Err(Error::msg(format!(
                        "the server's save is a unit from a core with its own save layout; {} keeps a plain save file, so it wasn't applied",
                        plan.label
                    )));
                }
                let fname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if *exists && body.is_empty() {
                    return Err(Error::msg("the server's save is empty, so it wasn't applied over the one on this device"));
                }
                if *exists {
                    saves::backup_file(path, &backup, &fname)?;
                }
                crate::fsio::write_atomic(path, body)?;
                Ok(Placed { name: fname, marked })
            }
            Kind::Unit(route) => {
                ensure_identified(route, cx.id, cx.rom)?;
                if let Some(local) = cx.local {
                    local.backup_to(&backup)?;
                }
                let blob = self.state.sigil_state(&route.state_key());
                let restored = unit::restore(route, cx.id, &plan.content_name, bytes, Some(server_name), blob.as_deref())
                    .map_err(|e| restore_error(route, e))?;
                self.state.set_sigil_state(&route.state_key(), &restored.state);
                Ok(Placed { name: upload_name(&cx.rom.stem, &extension_of_unit(bytes)), marked: restored.hardcore_marker })
            }
            Kind::Folder { content, title_id } => {
                let title_id = ensure_title_id(title_id, &name_base(cx.rom, Some(plan)))?;
                if let Some(local) = cx.local {
                    local.backup_to(&backup)?;
                }
                let (body, marked) = hardcore::split(bytes);
                let restored = xenia::restore(content, title_id, body)?;
                tracing::debug!("restored {} file(s) into {}, {} header(s) written", restored.files, restored.dir.display(), restored.headers_written);
                Ok(Placed { name: upload_name(&name_base(cx.rom, Some(plan)), "zip"), marked })
            }
        }
    }

    async fn download_legacy(&mut self, cx: &Cx<'_>, plan: &Plan, route: &unit::Route, bundle: LegacyBundle<'_>, report: &mut SyncReport) -> Result<()> {
        let LegacyBundle { save_id, bytes, hash: legacy_hash } = bundle;
        let backup = saves::backup_dir_for(&self.backup_dir, &plan.label);
        save_folders_present(route)?;
        let dest = |rel: &str| unit::file_in(&cx.env.data_root, route.sd_card.as_deref(), rel);
        saves::unpack_bundle_with(bytes, dest, &backup)?;
        // The files are on disk. A converted save is stored again below, which records it too.
        let confirmed = self.confirm(save_id, legacy_hash).await;
        let converted = if ensure_identified(route, cx.id, cx.rom).is_ok() { unit::collect(route, cx.id, &plan.content_name, None)? } else { None };
        let Some(u) = converted else {
            self.remember_download(cx, &plan.label, legacy_hash, save_id, None, false);
            self.state.save_record(cx.rom.rom_id, &plan.label).unconfirmed = !confirmed;
            report.downloaded.push(upload_name(&cx.rom.stem, "zip"));
            return Ok(());
        };
        let file_name = upload_name(&cx.rom.stem, &u.extension());
        let params = self.upload_params(cx, &plan.label, Some(SLOT.to_string()), &u.content_hash, &file_name);
        let saved = self.client.store_save(Some(save_id), &params, u.data.clone()).await?;
        let stored = saved.content_hash.clone().unwrap_or_else(|| u.content_hash.clone());
        self.remember_download(cx, &plan.label, &stored, saved.id, saved.updated_at.clone(), false);
        self.state.set_sigil_state(&route.state_key(), &u.state);
        report.downloaded.push(file_name);
        Ok(())
    }

    fn remember_download(&mut self, cx: &Cx<'_>, label: &str, hash: &str, save_id: i64, server_updated_at: Option<String>, hardcore: bool) {
        self.state.save_exchanged(cx.rom.rom_id, label, hash, Some(save_id), server_updated_at, hardcore);
    }

    /// Whether a push of `rom_id`'s save goes up as hardcore. Shared by both engines: it asks the
    /// emulator for its session only when the save changed during one.
    fn push_is_hardcore(&mut self, rom_id: i64, emulator: &str, env: &EmuEnv, changed: bool, in_session: bool) -> bool {
        self.state.push_is_hardcore(rom_id, emulator, changed, in_session, || hardcore::session_is_hardcore(env))
    }

    fn upload_params(&self, cx: &Cx<'_>, emulator: &str, slot: Option<String>, content_hash: &str, file_name: &str) -> UploadParams {
        UploadParams {
            rom_id: cx.rom.rom_id,
            emulator: Some(emulator.to_string()),
            slot,
            device_id: Some(self.device_id.to_string()),
            session_id: Some(cx.session_id),
            content_hash: Some(content_hash.to_string()),
            file_name: file_name.to_string(),
        }
    }

    async fn resolve_conflict(&mut self, op: &Operation, cx: &Cx<'_>, report: &mut SyncReport) -> Result<()> {
        let server_id = op.save_id.ok_or_else(|| Error::msg("conflict without save_id"))?;
        let Some(local) = cx.local else {
            return self.download(cx, server_id, op, report).await;
        };
        if let Some(Plan { kind: Kind::Xbox { image, .. }, .. }) = cx.plan {
            if matches!(self.policy, ConflictPolicy::KeepBoth | ConflictPolicy::ServerWins) {
                xbox::check_writable(image).map_err(|e| Error::msg(format!("the conflict was not settled: {e}. Close xemu and sync again")))?;
            }
        }
        match self.policy {
            ConflictPolicy::Ask => {
                report.conflicts.push(PendingConflict {
                    rom_id: cx.rom.rom_id,
                    file_name: local.file_name.clone(),
                    server_updated_at: op.server_updated_at.clone(),
                    reason: op.reason.clone(),
                });
                Ok(())
            }
            ConflictPolicy::ServerWins => self.download(cx, server_id, op, report).await,
            ConflictPolicy::KeepBoth => {
                self.upload(cx, local, None, conflict_archive_name(cx, local), None, report).await?;
                self.download(cx, server_id, op, report).await
            }
            ConflictPolicy::DeviceWins => self.upload(cx, local, Some(local.slot.clone()), local.file_name.clone(), Some(server_id), report).await,
        }
    }

    fn record_synced(&mut self, cx: &Cx<'_>, local: &LocalUnit, hash: &str, save_id: Option<i64>, server_updated_at: Option<String>) {
        self.state.save_exchanged(cx.rom.rom_id, &local.emulator, hash, save_id, server_updated_at, local.marked);
        if let (LocalKind::Unit(u), Some(Plan { kind: Kind::Unit(route), .. })) = (&local.kind, cx.plan) {
            self.state.set_sigil_state(&route.state_key(), &u.state);
        }
    }
}

fn extension_of_unit(bytes: &[u8]) -> String {
    if saves::is_zip(bytes) { "zip".into() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom(platform: &str, launch: &str) -> LocalRom {
        LocalRom { rom_id: 5, platform_slug: platform.into(), launch_path: PathBuf::from(launch), stem: "Game".into(), ..Default::default() }
    }

    #[test]
    fn a_403_on_play_time_names_the_missing_scope_and_other_failures_keep_the_server_text() {
        let status = |code| Error::Status { status: code, url: "http://romm/api/play-sessions".into(), body: "Forbidden".into() };
        let refused = play_time_failure(&status(403));
        assert!(refused.contains("roms.user.write") && refused.contains("403"), "{refused}");
        let broken = play_time_failure(&status(500));
        assert!(broken.starts_with("reporting play time: ") && broken.contains("500") && !broken.contains("roms.user.write"), "{broken}");
        assert!(play_time_failure(&Error::msg("connection reset")).contains("connection reset"));
    }

    #[test]
    fn an_empty_or_erased_plain_save_is_no_save() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("g.srm");
        let none = |platform: &str, bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            holds_no_save(platform, &path, bytes.len() as u64).unwrap()
        };
        assert!(none("nds", &[0xFF; 512]) && none("genesis", &[0xFF; 64]) && none("snes", &[]));
        assert!(!none("nds", &[0xFF, 0x00, 0xFF]));
        assert!(!none("snes", &[0xFF; 512]), "only where Sigil reads an erased chip that way");
    }

    fn state_with(identity: Identity) -> State {
        let mut s = State::default();
        s.roms.insert(5, LocalRom { rom_id: 5, identity: Some(identity), ..Default::default() });
        s
    }

    fn read_as(platform: &str, source: &str) -> Identity {
        Identity { source: source.into(), platform: unit::platform_slug(platform), title_id: "T".into(), ..Default::default() }
    }

    #[test]
    fn a_cached_identity_is_used_while_the_launch_file_and_platform_are_unchanged() {
        let state = state_with(read_as("ngc", "/roms/Game.iso"));
        assert_eq!(cached_identity(&state, &rom("gc", "/roms/Game.iso")).map(|i| i.title_id), Some("T".into()));
    }

    #[test]
    fn a_cached_identity_is_dropped_when_the_launch_file_changes() {
        let state = state_with(read_as("psp", "/roms/Old.iso"));
        assert!(cached_identity(&state, &rom("psp", "/roms/New.iso")).is_none());
    }

    #[test]
    fn a_cached_identity_is_dropped_when_the_platform_changes() {
        let state = state_with(read_as("psp", "/roms/Game.iso"));
        assert!(cached_identity(&state, &rom("psvita", "/roms/Game.iso")).is_none());
    }

    #[test]
    fn nothing_is_cached_for_a_game_that_was_never_read() {
        assert!(cached_identity(&State::default(), &rom("psp", "/roms/Game.iso")).is_none());
    }
}
