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

export interface EmulatorChoice {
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
  choices: EmulatorChoice[];
  selected: string;
  automaticLabel: string | null;
  ignoredOverride: string | null;
  hidden: boolean;
}

export interface Version {
  id: number;
  label: string;
  isDefault: boolean;
  installed: boolean;
}

export interface VersionSize {
  id: number;
  sizeBytes: number;
  multiFile: boolean;
  /** Why this copy can't be downloaded, when it can't. */
  unavailable?: string | null;
}

export interface Game {
  id: number;
  name: string;
  platformId: number;
  platformSlug: string;
  installed: boolean;
  sizeBytes: number;
  multiFile: boolean;
  coverPath: string | null;
  unavailable?: string | null;
  versions: Version[];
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
  hiddenOnly?: boolean;
}

export interface LibraryEvent {
  phase: "loading" | "finished" | "failed";
  loaded: number;
  total: number | null;
  error: string | null;
}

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

export type EmulatorSettings = Record<string, Record<string, string>>;

export interface EmulationScope {
  scope: string;
  name: string;
  core: string | null;
  installed: boolean;
  platforms: string[];
  settings: EmulationSetting[];
}

export interface EmulationSetting {
  id: string;
  label: string;
  help: string;
  choices: { value: string; label: string }[];
}

export type SettingsTab = "general" | "controller" | "connection";

export type EmulatorsTab = "executables" | "bios" | "mapping" | "settings";

export type RaState = "ready" | "no_set" | "not_linked";

export interface Achievement {
  id: number;
  title: string;
  description: string;
  points: number;
  kind: string;
  earned: boolean;
  hardcore: boolean;
  earned_at: string | null;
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
  award: string | null;
  last_earned: string | null;
  progress_missing: boolean;
  achievements: Achievement[];
  stale: boolean;
  fetched_at: string | null;
}

export type View =
  | { kind: "library"; platform: Platform | null }
  | { kind: "installed" }
  | { kind: "hidden" }
  | { kind: "emulators" }
  | { kind: "settings" };
