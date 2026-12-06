// Mirrors the DTOs in src-tauri/src/lib.rs and romm-core, all camelCase except the achievements ones (snake_case: they are also kept on disk as the offline copy).

export interface Status {
  loggedIn: boolean;
  serverUrl: string | null;
  deviceName: string | null;
  version: string;
  warnings: string[];
}

export interface LoginArgs {
  server: string;
  code?: string;
  token?: string;
  insecure: boolean;
  deviceName?: string;
}

/** One thing that can play a platform: a standalone emulator or RetroArch with a core. */
export interface EmulatorChoice {
  /** `dolphin` or `retroarch:gambatte`; pass back to `setPlatformChoice` unchanged. */
  value: string;
  label: string;
  installed: boolean;
}

export interface Platform {
  id: number;
  slug: string;
  name: string;
  romCount: number;
  firmwareCount: number;
  emulator: string | null;
  emulatorName: string | null;
  emulatorInstalled: boolean;
  /** Only emulators/cores that can actually play this platform. Empty = nothing can yet. */
  choices: EmulatorChoice[];
  /** The saved choice's `value`, or "" for Automatic. */
  selected: string;
  /** What Automatic resolves to; null when nothing can play the platform. */
  automaticLabel: string | null;
  /** A saved emulator that can't play this platform and is being ignored. */
  ignoredOverride: string | null;
  /** Hidden from the game browser (sidebar, All games, Installed, search). Still listed on the Emulators page so it can be shown again. */
  hidden: boolean;
}

/** One copy of a game (a region, a revision...). Each is its own ROM: install, play and sync it by `id`. */
export interface Version {
  id: number;
  /** Read from the file name, e.g. `Europe · En,Fr,De`. */
  label: string;
  /** The copy the server chose to represent the game; the one the library shows. */
  isDefault: boolean;
  installed: boolean;
}

/** How big one version of a game is on the server. */
export interface VersionSize {
  id: number;
  sizeBytes: number;
  multiFile: boolean;
}

export interface Game {
  /** The primary copy's ROM id (the server's choice). */
  id: number;
  name: string;
  platformId: number;
  platformSlug: string;
  /** Any copy installed. */
  installed: boolean;
  /** The primary copy's size. */
  sizeBytes: number;
  multiFile: boolean;
  coverPath: string | null;
  /** Every copy, the primary first, when there is more than one; empty = nothing to choose. */
  versions: Version[];
  /** Installed list only: tells apart two installed copies of the same game. */
  versionLabel: string | null;
}

export interface GamesPage {
  items: Game[];
  total: number | null;
}

export interface GamesArgs {
  platformId?: number;
  search?: string;
  offset: number;
  limit: number;
  installedOnly?: boolean;
  /** Only the games of platforms the user has hidden: the "Hidden platforms" view, the one place they are listed. */
  hiddenOnly?: boolean;
}

/** Progress of loading the whole library from the server (`romm://library`). */
export interface LibraryEvent {
  phase: "loading" | "finished" | "failed";
  loaded: number;
  total: number | null;
  error: string | null;
}

/**
 * What one kind of sync did, by file name. Only save states are ever skipped (for their size) or managed
 * (held by a RomM sync channel, which refuses to have them rewritten, so they are left as the server has them).
 */
export interface TransferSummary {
  uploaded: string[];
  downloaded: string[];
  archived: string[];
  conflicts: string[];
  skipped: string[];
  managed: string[];
  failed: string[];
}

export interface SyncSummary {
  saves: TransferSummary;
  states: TransferSummary;
}

export interface PlaySummary {
  playedSecs: number;
  exitCode: number | null;
  notes: string[];
  sync: SyncSummary;
}

export interface SyncAllResult {
  games: number;
  skipped: string[];
  summary: SyncSummary;
}

export type Phase = "started" | "syncing" | "running" | "saving" | "finished" | "failed";

export interface JobEvent<T = unknown> {
  romId: number;
  phase: Phase;
  error: string | null;
  result: T | null;
}

export interface ProgressEvent {
  romId: number;
  done: number;
  total: number | null;
}

export type SaveStatus = "synced" | "modified" | "never_synced";

export interface SaveView {
  name: string;
  size: number;
  modified: string | null;
  detail: string | null;
  status: SaveStatus;
}

export type StateStatus = "in_sync" | "local_newer" | "server_newer" | "local_only" | "server_only" | "conflict" | "unverified" | "managed";

export interface StateView {
  name: string;
  localSize: number | null;
  localModified: string | null;
  serverSize: number | null;
  serverUpdatedAt: string | null;
  status: StateStatus;
}

export interface EmulatorRef {
  id: string;
  name: string;
  installed: boolean;
  problem: string | null;
}

export interface Details {
  installed: boolean;
  installPath: string | null;
  emulator: EmulatorRef | null;
  saves: SaveView[];
  states: StateView[];
  statesError: string | null;
  statesEnabled: boolean;
}

export interface Emulator {
  id: string;
  name: string;
  installed: boolean;
  flatpak: boolean;
  path: string | null;
  dataDir: string | null;
  overridePath: string | null;
  platforms: string[];
  problem: string | null;
}

export interface Bios {
  file: string;
  status: string;
}

export type ConflictPolicy = "keep_both" | "server_wins" | "device_wins" | "ask";

export interface Settings {
  romDir: string;
  syncStates: boolean;
  maxStateMb: number;
  conflictPolicy: ConflictPolicy;
  deviceName: string | null;
  acceptInvalidCerts: boolean;
}

/** What's been chosen under Emulators & BIOS → Emulator settings: scope → setting id → choice value. A missing entry means "don't change". */
export type EmulatorSettings = Record<string, Record<string, string>>;

/** Mirrors `EmulationScopeDto`: one emulator, or one RetroArch core, and what the app can control for it. */
export interface EmulationScope {
  /** The emulator's id, or `retroarch:<core>`; the key into `EmulatorSettings`. */
  scope: string;
  emulatorId: string;
  name: string;
  core: string | null;
  installed: boolean;
  platforms: string[];
  /** True when applying these settings edits one of the emulator's own files; false when it's all command-line arguments. */
  changesFiles: boolean;
  settings: EmulationSetting[];
}

export interface EmulationSetting {
  id: string;
  label: string;
  help: string;
  choices: { value: string; label: string }[];
}

export type SettingsTab = "general" | "controller" | "connection";

/** The tabs of the Emulators & BIOS page. */
export type EmulatorsTab = "executables" | "bios" | "mapping" | "settings";

/** Mirrors `romm_core::achievements` (snake_case, passed through as-is; the offline copy on disk has the same names). */
export type RaState = "ready" | "no_set" | "not_linked";

export interface Achievement {
  id: number;
  title: string;
  description: string;
  points: number;
  /** `progression`, `win_condition`, `missable`, or "". */
  kind: string;
  earned: boolean;
  /** Earned in hardcore mode. */
  hardcore: boolean;
  /** RFC 3339 (UTC). */
  earned_at: string | null;
  /** Server path of the badge to show (coloured if earned, greyed if not); load it with `loadCover`. */
  badge: string | null;
}

export interface AchievementsView {
  state: RaState;
  ra_username: string | null;
  total: number;
  earned: number;
  earned_hardcore: number;
  points_total: number;
  points_earned: number;
  /** `completed`, `mastered`, `beaten-softcore`, `beaten-hardcore`, or null. */
  award: string | null;
  last_earned: string | null;
  /** RomM holds no RetroAchievements progress for this user yet, so "0 earned" may mean "never fetched". */
  progress_missing: boolean;
  achievements: Achievement[];
  /** Served from the saved copy because the server couldn't be reached. */
  stale: boolean;
  fetched_at: string | null;
}

export type View =
  | { kind: "library"; platform: Platform | null }
  | { kind: "installed" }
  /** The games of every hidden platform, which are listed nowhere else. */
  | { kind: "hidden" }
  | { kind: "emulators" }
  | { kind: "settings" };
