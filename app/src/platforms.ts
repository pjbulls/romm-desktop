import type { Platform, View } from "./types";

export function visiblePlatforms(platforms: Platform[]): Platform[] {
  return platforms.filter((p) => !p.hidden);
}

export function hiddenPlatformCount(platforms: Platform[]): number {
  return platforms.filter((p) => p.hidden && p.romCount > 0).length;
}

export function withHidden(platforms: Platform[], slug: string, hidden: boolean): Platform[] {
  return platforms.map((p) => (p.slug === slug && p.hidden !== hidden ? { ...p, hidden } : p));
}

export function viewAfterPlatformsChange(view: View, platforms: Platform[]): View {
  if (view.kind === "hidden") return hiddenPlatformCount(platforms) === 0 ? { kind: "library", platform: null } : view;
  if (view.kind !== "library" || !view.platform) return view;
  const slug = view.platform.slug;
  return platforms.some((p) => p.slug === slug && p.hidden) ? { kind: "library", platform: null } : view;
}
