//! Wire types for the parts of the RomM API this client uses.
//!
//! Checked against RomM's response schemas (backend/endpoints/responses/*.py)
//! and the device-sync-protocol docs. Every non-essential field is optional or
//! defaulted so a server upgrade that adds or drops rarely-used fields doesn't
//! break deserialisation.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Firmware {
    pub id: i64,
    pub platform_id: i64,
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub md5_hash: String,
    #[serde(default)]
    pub is_verified: bool,
    #[serde(default)]
    pub missing_from_fs: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Platform {
    pub id: i64,
    pub slug: String,
    pub fs_slug: String,
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub rom_count: i64,
    #[serde(default)]
    pub firmware: Vec<Firmware>,
}

impl Platform {
    pub fn title(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RomFile {
    pub id: i64,
    pub rom_id: i64,
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub md5_hash: Option<String>,
    #[serde(default)]
    pub is_top_level: bool,
    /// `game`, `dlc`, `patch`...; null for a file RomM didn't categorise. Only game files carry saves.
    #[serde(default)]
    pub category: Option<String>,
    /// The file is gone from disk.
    #[serde(default)]
    pub missing_from_fs: bool,
}

/// How big one ROM is on the server (see `RommClient::rom_sizes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RomSize {
    pub id: i64,
    pub bytes: u64,
    /// More than one file; the download is then a zip.
    pub multi_file: bool,
}

/// One entry of a ROM's `sibling_roms`: another file of the same game on the same platform
/// (a different region, revision, translation...). RomM sends only these five fields, so
/// anything more (regions, revision) has to be read from the file name; see `versions`.
#[derive(Debug, Clone, Deserialize)]
pub struct SiblingRom {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub fs_name_no_tags: String,
    #[serde(default)]
    pub fs_name_no_ext: String,
    #[serde(default)]
    pub is_main_sibling: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rom {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    pub fs_name: String,
    #[serde(default)]
    pub fs_name_no_ext: String,
    #[serde(default)]
    pub fs_size_bytes: u64,
    pub platform_id: i64,
    pub platform_slug: String,
    pub platform_fs_slug: String,
    #[serde(default)]
    pub has_multiple_files: bool,
    #[serde(default)]
    pub files: Vec<RomFile>,
    #[serde(default)]
    pub path_cover_small: Option<String>,
    /// The other versions of this game. When the list was requested with `group_by_meta_id`,
    /// this ROM is the one RomM picked to represent the group (see `versions`).
    #[serde(default)]
    pub sibling_roms: Vec<SiblingRom>,
}

impl Rom {
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.fs_name_no_ext)
    }
}

/// RomM's `LimitOffsetPage` (`total` is null when the caller opts out of the count).
#[derive(Debug, Clone, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    #[serde(default)]
    pub total: Option<i64>,
    #[serde(default)]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Save {
    pub id: i64,
    pub rom_id: i64,
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Response of `POST /api/client-tokens/exchange`.
#[derive(Debug, Clone, Deserialize)]
pub struct TokenExchange {
    pub raw_token: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceRegistration {
    pub name: String,
    pub platform: String,
    pub client: String,
    pub client_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    pub sync_mode: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    pub device_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NegotiateSave {
    pub rom_id: i64,
    pub file_name: String,
    pub slot: Option<String>,
    pub emulator: Option<String>,
    /// RomM's `content_hash` of the file as it would be uploaded (see `unit::content_hash`): md5 of a
    /// plain file, or of a zip's sorted `<entry>:<entry md5>` lines.
    pub content_hash: String,
    /// ISO 8601, UTC.
    pub updated_at: String,
    pub file_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NegotiateRequest {
    pub device_id: String,
    pub saves: Vec<NegotiateSave>,
    pub rom_ids: Vec<i64>,
    pub restore_unlisted: bool,
    /// Left out unless set: Argosy's negotiate has no filter, and a filter would hide saves other
    /// clients wrote under a different emulator label (`ppsspp_gold`, a libretro core's name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emulators: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Upload,
    Download,
    Conflict,
    Delete,
    NoOp,
    /// An action a newer RomM has added. Not to be read as any of the above: see `Syncer::apply`.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Operation {
    pub action: Action,
    pub rom_id: i64,
    #[serde(default)]
    pub save_id: Option<i64>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub server_updated_at: Option<String>,
    #[serde(default)]
    pub server_content_hash: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NegotiateResponse {
    pub session_id: i64,
    #[serde(default)]
    pub operations: Vec<Operation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaySession {
    pub rom_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_slot: Option<String>,
    pub start_time: String,
    pub end_time: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompleteRequest {
    pub operations_completed: u32,
    pub operations_failed: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub play_sessions: Vec<PlaySession>,
}

/// Query parameters for `POST /api/saves` / `PUT /api/saves/{id}`.
#[derive(Debug, Clone, Default)]
pub struct UploadParams {
    pub rom_id: i64,
    pub emulator: Option<String>,
    /// `None` = archival save that the server never pairs with another.
    pub slot: Option<String>,
    pub device_id: Option<String>,
    pub session_id: Option<i64>,
    pub content_hash: Option<String>,
    pub file_name: String,
}

/// A save state as listed by `GET /api/states`.
///
/// RomM 5.5 gives a state a `content_hash` (the MD5 of its file, or of a zip's entries) when it is uploaded;
/// states from before it have none until RomM reads them. `updated_at` and the size are what is left to go by
/// then, and `updated_at` is not proof of a change: a RomM up to 5.5.0-beta.1 moves it for every state a
/// snapshot prune keeps (fixed after beta.1, rommapp/romm#5718).
#[derive(Debug, Clone, Deserialize)]
pub struct StateInfo {
    pub id: i64,
    pub rom_id: i64,
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub missing_from_fs: bool,
    /// The sync channel (RomM 5.5+) a snapshot put this state in; null for a state no channel holds, and for every
    /// state on an older server. RomM refuses to rewrite or delete a state a channel holds (409): only a new
    /// snapshot changes it, so a client that writes snapshots (Argosy 3.0 does) owns the states it pushed.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Null for a state RomM has not hashed yet, and on a server older than 5.5. Equal hashes prove equal bytes;
    /// unequal ones prove nothing across formats (a zip is hashed by its entries, not as a file).
    #[serde(default)]
    pub content_hash: Option<String>,
}

impl StateInfo {
    /// Does a RomM sync channel hold this state, so that it can be read but not written directly?
    pub fn is_channel_managed(&self) -> bool {
        self.channel_id.as_deref().is_some_and(|c| !c.is_empty())
    }
}

// ------------------------------------------------------------- RetroAchievements
//
// RomM does not talk to the emulator. It asks retroachievements.org about the user's
// `ra_username` and stores the result, so everything here is read from RomM:
//   * the game's achievement list: `GET /api/roms/{id}` -> `merged_ra_metadata`
//   * what the user has earned:    `GET /api/users/me`  -> `ra_progression`
// Sources: backend/handler/metadata/ra_handler.py (RAMetadata, RAUserProgression).

/// Earned-achievement ids are the achievement's *badge name* (`id=badge_name` in RomM's
/// `get_user_progression`), not its numeric id. RomM's type says `str`, but accept a number too
/// so a server that changes its mind doesn't take the whole panel down.
fn string_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    use serde::de::Error as _;
    match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        other => Err(D::Error::custom(format!("expected a string or number, got {other}"))),
    }
}

/// One achievement in a game's set.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaAchievement {
    #[serde(default)]
    pub ra_id: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub points: Option<i64>,
    /// RA's badge name. This is what `RaEarned::id` refers to; not unique (see `achievements.rs`).
    #[serde(default)]
    pub badge_id: Option<String>,
    /// Server-relative (`/assets/romm/resources/...`), already rewritten by RomM.
    #[serde(default)]
    pub badge_path: Option<String>,
    #[serde(default)]
    pub badge_path_lock: Option<String>,
    #[serde(default)]
    pub display_order: Option<i64>,
    /// `progression`, `win_condition`, `missable`, or empty.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaMetadata {
    #[serde(default)]
    pub achievements: Vec<RaAchievement>,
}

/// The slice of `GET /api/roms/{id}` that matters for achievements.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomRa {
    #[serde(default)]
    pub ra_id: Option<i64>,
    #[serde(default)]
    pub merged_ra_metadata: Option<RaMetadata>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RaEarned {
    #[serde(deserialize_with = "string_or_number")]
    pub id: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub date_hardcore: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaGameProgress {
    #[serde(default)]
    pub rom_ra_id: Option<i64>,
    #[serde(default)]
    pub max_possible: Option<i64>,
    #[serde(default)]
    pub num_awarded: Option<i64>,
    #[serde(default)]
    pub num_awarded_hardcore: Option<i64>,
    #[serde(default)]
    pub most_recent_awarded_date: Option<String>,
    /// `completed`, `mastered`, `beaten-softcore`, `beaten-hardcore`, or null.
    #[serde(default)]
    pub highest_award_kind: Option<String>,
    #[serde(default)]
    pub earned_achievements: Vec<RaEarned>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaProgression {
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub results: Vec<RaGameProgress>,
}

/// `GET /api/users/me` (scope `me.read`), trimmed to what we use.
#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    pub id: i64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub ra_username: Option<String>,
    #[serde(default)]
    pub ra_progression: Option<RaProgression>,
}

// ------------------------------------------------------------------------------------------------
// Snapshots (RomM 5.5+)
// ------------------------------------------------------------------------------------------------

/// What a server can do, read from its heartbeat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub version: String,
    /// RomM 5.5+: a game's saves live in channels and are written as snapshots. The heartbeat says so
    /// by having a `SAVE_SYNC` section, which no older server has; Argosy reads it the same way.
    pub snapshots: bool,
}

impl Capabilities {
    pub fn from_heartbeat(v: &serde_json::Value) -> Self {
        Self {
            version: v.pointer("/SYSTEM/VERSION").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
            snapshots: v.get("SAVE_SYNC").is_some_and(serde_json::Value::is_object),
        }
    }
}

/// The save in a snapshot, with where to fetch its bytes.
#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotSave {
    pub id: i64,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub identity_hash: Option<String>,
    #[serde(default)]
    pub shape: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    /// Server-relative, query included.
    #[serde(default)]
    pub download_path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Snapshot {
    pub id: i64,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub is_hardcore: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub save: Option<SnapshotSave>,
}

/// One playthrough of one ROM file: a line of snapshots with a current one.
#[derive(Debug, Clone, Deserialize)]
pub struct Channel {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub is_own: bool,
    #[serde(default)]
    pub is_hardcore: bool,
    #[serde(default)]
    pub rom_file_id: Option<i64>,
    /// Null while the channel is empty.
    #[serde(default)]
    pub current: Option<Snapshot>,
}

/// The save a push carries, by hash. `shape` is `SINGLE`, `MULTI` or `FOLDER`; `format` is `native`
/// (the emulator's own files) or `neutral` (a unit Sigil built).
#[derive(Debug, Clone, Serialize)]
pub struct ManifestSave {
    pub hash: String,
    pub shape: String,
    pub format: String,
}

/// The `manifest` part of `POST /api/snapshots`.
#[derive(Debug, Clone, Serialize)]
pub struct Manifest {
    pub rom_file_id: i64,
    pub channel_id: String,
    /// Only for a channel the server has yet to create.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The snapshot the push expects to be the channel's current. Always sent: `null` says the push
    /// expects an empty channel, and leaving it out would let the server guess.
    pub expected_current_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_snapshot_id: Option<i64>,
    pub save: ManifestSave,
    pub is_hardcore: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approve_hardcore_downgrade: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emulator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emulator_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_version: Option<String>,
}

/// The body of a 409 to a push.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PushConflict {
    /// The channel's current, which the push didn't build on.
    #[serde(default)]
    pub current: Option<Snapshot>,
    /// What the server stored the push as: a branch, so nothing is lost.
    #[serde(default)]
    pub branch: Option<Snapshot>,
    #[serde(default)]
    pub reason: Option<String>,
    /// The push would have replaced a hardcore save with a casual one.
    #[serde(default)]
    pub hardcore_downgrade: bool,
}

/// What the server made of a push.
#[derive(Debug, Clone)]
pub enum PushOutcome {
    /// Stored (`created`), or already what the channel held (not `created`).
    Written { snapshot: Box<Snapshot>, created: bool },
    /// The channel moved on; the push was kept as a branch.
    Conflict(Box<PushConflict>),
    /// A casual save over a hardcore current, and the push didn't approve that.
    HardcoreDowngrade,
    /// The manifest names content the server lacks and the push didn't send: the part names.
    Missing(Vec<String>),
    /// The parent snapshot named doesn't exist (any more).
    ParentMissing,
}
