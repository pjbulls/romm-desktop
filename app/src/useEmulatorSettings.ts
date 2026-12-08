import { useCallback, useEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { sameChoices } from "./emulation";
import { useStore } from "./store";
import type { EmulationScope, EmulatorSettings } from "./types";

export function useEmulatorSettings(wanted: boolean) {
  const { push } = useStore();
  const [scopes, setScopes] = useState<EmulationScope[] | null>(null);
  const [saved, setSaved] = useState<EmulatorSettings | null>(null);
  const [values, setValues] = useState<EmulatorSettings>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const started = useRef(false);

  useEffect(() => {
    if (!wanted || started.current) return;
    started.current = true;
    api.emulationSchema().then(setScopes).catch((e) => setError(errMsg(e)));
    api.emulatorSettings().then((v) => { setSaved(v); setValues(v); }).catch((e) => setError(errMsg(e)));
  }, [wanted]);

  const save = useCallback(async () => {
    setBusy(true);
    try {
      await api.saveEmulatorSettings(values);
      setSaved(values);
      push("success", "Emulator settings saved");
    } catch (e) {
      push("error", "Couldn't save emulator settings", [errMsg(e)]);
    } finally {
      setBusy(false);
    }
  }, [values, push]);

  return {
    scopes: scopes && saved ? scopes : null,
    error,
    values,
    setValues,
    dirty: saved !== null && !sameChoices(values, saved),
    busy,
    save,
    discard: () => saved && setValues(saved),
  };
}
