import type { EmulatorSettings, Settings, SettingsTab } from "./types";

export function chosen(values: EmulatorSettings, scope: string, id: string): string {
  return values[scope]?.[id] ?? "";
}

function tidy(values: EmulatorSettings): EmulatorSettings {
  const out: EmulatorSettings = {};
  for (const scope of Object.keys(values).sort()) {
    const kept = Object.keys(values[scope]).sort().filter((id) => values[scope][id] !== "");
    if (kept.length) out[scope] = Object.fromEntries(kept.map((id) => [id, values[scope][id]]));
  }
  return out;
}

export function setChoice(values: EmulatorSettings, scope: string, id: string, value: string): EmulatorSettings {
  return tidy({ ...values, [scope]: { ...values[scope], [id]: value } });
}

export function clearScope(values: EmulatorSettings, scope: string): EmulatorSettings {
  const { [scope]: _dropped, ...rest } = values;
  return tidy(rest);
}

export function countChosen(values: EmulatorSettings, scope: string): number {
  return Object.values(values[scope] ?? {}).filter((v) => v !== "").length;
}

export function sameChoices(a: EmulatorSettings, b: EmulatorSettings): boolean {
  return JSON.stringify(tidy(a)) === JSON.stringify(tidy(b));
}

export function dirtyTabs(form: Settings, saved: Settings): Set<SettingsTab> {
  const out = new Set<SettingsTab>();
  if (form.acceptInvalidCerts !== saved.acceptInvalidCerts) out.add("connection");
  const rest = (s: Settings) => {
    const { acceptInvalidCerts: _c, ...others } = s;
    return JSON.stringify(others);
  };
  if (rest(form) !== rest(saved)) out.add("general");
  return out;
}
