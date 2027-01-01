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
    pub missing_from_fs: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Platform {
    pub id: i64,
    pub slug: String,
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
    pub category: Option<String>,
    #[serde(default)]
    pub missing_from_fs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RomSize {
    pub id: i64,
    pub bytes: u64,
    pub multi_file: bool,
    /// See [`Rom::no_file_reason`].
    pub unavailable: Option<&'static str>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SiblingRom {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub fs_name_no_ext: String,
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
    /// A folder with one file of its own, beside subfolders such as `update/` or nothing at all.
    #[serde(default)]
    pub has_nested_single_file: bool,
    #[serde(default)]
    pub files: Vec<RomFile>,
    #[serde(default)]
    pub path_cover_small: Option<String>,
    #[serde(default)]
    pub sibling_roms: Vec<SiblingRom>,
    /// Whether a file on the server backs this game. RomM 5.5+ says so; before that there are only the flags below.
    #[serde(default)]
    pub has_file_on_disk: Option<bool>,
    #[serde(default)]
    pub missing_from_fs: bool,
    #[serde(default)]
    pub is_physical: bool,
    /// RomM 5.6+: listed from a store library, with no file and no physical copy.
    #[serde(default)]
    pub is_metadata_only: bool,
}

impl Rom {
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.fs_name_no_ext)
    }

    /// Why there is nothing to download, in words for the user; `None` when there is a file.
    pub fn no_file_reason(&self) -> Option<&'static str> {
        if self.has_file_on_disk.unwrap_or(!(self.missing_from_fs || self.is_physical || self.is_metadata_only)) {
            return None;
        }
        Some(if self.is_physical {
            "This is a physical copy, so RomM has no file to download."
        } else if self.missing_from_fs {
            "This game's file is missing on the RomM server."
        } else {
            "RomM lists this game without a file to download."
        })
    }
}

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
    pub content_hash: String,
    pub updated_at: String,
    pub file_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NegotiateRequest {
    pub device_id: String,
    pub saves: Vec<NegotiateSave>,
    pub rom_ids: Vec<i64>,
    pub restore_unlisted: bool,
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

#[derive(Debug, Clone, Default)]
pub struct UploadParams {
    pub rom_id: i64,
    pub emulator: Option<String>,
    pub slot: Option<String>,
    pub device_id: Option<String>,
    pub session_id: Option<i64>,
    pub content_hash: Option<String>,
    pub file_name: String,
}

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
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub content_hash: Option<String>,
}

impl StateInfo {
    pub fn is_channel_managed(&self) -> bool {
        self.channel_id.as_deref().is_some_and(|c| !c.is_empty())
    }
}

fn string_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    use serde::de::Error as _;
    match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        other => Err(D::Error::custom(format!("expected a string or number, got {other}"))),
    }
}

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
    #[serde(default)]
    pub badge_id: Option<String>,
    #[serde(default)]
    pub badge_path: Option<String>,
    #[serde(default)]
    pub badge_path_lock: Option<String>,
    #[serde(default)]
    pub display_order: Option<i64>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaMetadata {
    #[serde(default)]
    pub achievements: Vec<RaAchievement>,
}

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

#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    pub id: i64,
    #[serde(default)]
    pub ra_username: Option<String>,
    #[serde(default)]
    pub ra_progression: Option<RaProgression>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether the server speaks snapshot sync (RomM 5.5+), which a heartbeat announces with a
    /// `SAVE_SYNC` section. Anything else is synced the older save-slot way.
    pub snapshots: bool,
}

impl Capabilities {
    pub fn from_heartbeat(v: &serde_json::Value) -> Self {
        Self { snapshots: v.get("SAVE_SYNC").is_some_and(serde_json::Value::is_object) }
    }
}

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
    #[serde(default)]
    pub states: StateBank,
}

/// The save states a snapshot carries, by core and then by slot (`auto`, `0`, `1`…).
pub type StateBank = std::collections::BTreeMap<String, std::collections::BTreeMap<String, BankedState>>;

/// A banked state is an ordinary state, which `/api/states` also lists under this id.
#[derive(Debug, Clone, Deserialize)]
pub struct BankedState {
    pub id: i64,
}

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
    #[serde(default)]
    pub current: Option<Snapshot>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ManifestSave {
    pub hash: String,
    pub shape: String,
    pub format: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Manifest {
    pub rom_file_id: i64,
    pub channel_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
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

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PushConflict {
    #[serde(default)]
    pub current: Option<Snapshot>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub hardcore_downgrade: bool,
}

#[derive(Debug, Clone)]
pub enum PushOutcome {
    Written { snapshot: Box<Snapshot>, created: bool },
    Conflict(Box<PushConflict>),
    HardcoreDowngrade,
    Missing(Vec<String>),
    ParentMissing,
}
