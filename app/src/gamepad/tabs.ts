export function hasTabs(root: ParentNode = document): boolean {
  return root.querySelectorAll(".main [role=tablist] [role=tab]").length > 1;
}

export function cycleTab(delta: number, root: ParentNode = document): boolean {
  const tabs = Array.from(root.querySelectorAll<HTMLElement>(".main [role=tablist] [role=tab]"));
  if (tabs.length < 2) return false;
  const i = Math.max(0, tabs.findIndex((t) => t.getAttribute("aria-selected") === "true"));
  const next = tabs[(i + delta + tabs.length) % tabs.length];
  next.click();
  next.focus({ preventScroll: true });
  return true;
}
