import type { Achievement, AchievementsView, Game, Platform } from "../types";

// Plain, valid values for the shapes the backend sends. A test names only what it cares about.

export const achievement = (id: number, over: Partial<Achievement> = {}): Achievement => ({
  id, title: `Achievement ${id}`, description: `Do thing ${id}`, points: 5, kind: "", earned: false, hardcore: false, earned_at: null, badge: null, ...over,
});

/** An achievement with the words a search would look for. */
export const titled = (id: number, title: string, description: string, over: Partial<Achievement> = {}): Achievement =>
  achievement(id, { title, description, ...over });

/** The set's view as the backend sends it; the totals follow from the achievements given. */
export const achievementsView = (achievements: Achievement[], over: Partial<AchievementsView> = {}): AchievementsView => ({
  state: "ready",
  ra_username: "pj",
  total: achievements.length,
  earned: achievements.filter((a) => a.earned).length,
  earned_hardcore: achievements.filter((a) => a.hardcore).length,
  points_total: achievements.reduce((n, a) => n + a.points, 0),
  points_earned: achievements.filter((a) => a.earned).reduce((n, a) => n + a.points, 0),
  award: null,
  last_earned: null,
  progress_missing: false,
  achievements,
  stale: false,
  fetched_at: null,
  ...over,
});

/** The view of a game RetroAchievements has no set for. */
export const noAchievements = (): AchievementsView => achievementsView([], { state: "no_set", ra_username: null });

export const game = (over: Partial<Game> = {}): Game => ({
  id: 1, name: "G", platformId: 1, platformSlug: "gba", installed: false, sizeBytes: 0, multiFile: false, coverPath: null, versions: [], versionLabel: null, ...over,
});

export const platform = (over: Partial<Platform> = {}): Platform => ({
  id: 1, slug: "p1", name: "Platform", romCount: 0, firmwareCount: 0, emulator: "dolphin", emulatorName: "Dolphin", emulatorInstalled: true,
  choices: [], selected: "", automaticLabel: null, ignoredOverride: null, hidden: false, ...over,
});

/** `status`, once signed in to a server. */
export const SIGNED_IN = { loggedIn: true, serverUrl: "http://x", deviceName: "d", version: "0", warnings: [] };

/** `game_details` for a game that isn't installed, with nothing saved, and an emulator that works. */
export const gameDetails = (over: Record<string, unknown> = {}) => ({
  installed: false, installPath: null, emulator: { id: "dolphin", name: "Dolphin", installed: true, problem: null },
  saves: [], states: [], statesError: null, statesEnabled: true, ...over,
});
