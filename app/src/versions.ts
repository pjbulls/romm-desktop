import type { Game, Version, VersionSize } from "./types";

type Overrides = Record<number, boolean>;

export function copyIds(game: Game): number[] {
  return game.versions.length > 0 ? game.versions.map((v) => v.id) : [game.id];
}

export function isCopyInstalled(game: Game, id: number, overrides: Overrides): boolean {
  const o = overrides[id];
  if (o !== undefined) return o;
  const v = game.versions.find((x) => x.id === id);
  return v ? v.installed : id === game.id && game.installed;
}

export function isGameInstalled(game: Game, overrides: Overrides): boolean {
  return copyIds(game).some((id) => isCopyInstalled(game, id, overrides));
}

export function initialCopy(game: Game, overrides: Overrides): number {
  if (isCopyInstalled(game, game.id, overrides)) return game.id;
  return copyIds(game).find((id) => isCopyInstalled(game, id, overrides)) ?? game.id;
}

export function versionOptionText(v: Version, installed: boolean): string {
  const notes = [v.isDefault && "default", installed && "installed"].filter(Boolean).join(", ");
  return notes ? `${v.label} — ${notes}` : v.label;
}

export interface CopyInfo {
  sizeBytes: number;
  multiFile: boolean;
  unavailable?: string | null;
}

export function copyInfo(game: Game, id: number, fetched: Record<number, VersionSize>): CopyInfo | null {
  if (id === game.id) return { sizeBytes: game.sizeBytes, multiFile: game.multiFile, unavailable: game.unavailable };
  const got = fetched[id];
  return got ? { sizeBytes: got.sizeBytes, multiFile: got.multiFile, unavailable: got.unavailable } : null;
}

export function otherCopyIds(game: Game): number[] {
  return game.versions.filter((v) => v.id !== game.id).map((v) => v.id);
}

export function versionCountText(game: Game): string {
  return game.versions.length > 1 ? `${game.versions.length} versions` : "";
}
