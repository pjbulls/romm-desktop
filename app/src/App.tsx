import { useCallback, useEffect, useMemo, useState } from "react";
import { api, errMsg } from "./api";
import { Emulators } from "./components/Emulators";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { Library } from "./components/Library";
import { Login } from "./components/Login";
import { Settings } from "./components/Settings";
import { Sidebar } from "./components/Sidebar";
import { Toasts } from "./components/Toasts";
import { hiddenPlatformCount, viewAfterPlatformsChange, visiblePlatforms, withHidden } from "./platforms";
import { useStore } from "./store";
import type { Platform, Status, View } from "./types";

export default function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const [fatal, setFatal] = useState<string | null>(null);
  const [platforms, setPlatforms] = useState<Platform[]>([]);
  const [view, setView] = useState<View>({ kind: "library", platform: null });
  const { push } = useStore();

  useEffect(() => {
    api.status().then(setStatus).catch((e) => setFatal(errMsg(e)));
  }, []);

  const loadPlatforms = useCallback(() => {
    api.platforms().then(setPlatforms).catch((e) => push("error", "Couldn't load platforms", [errMsg(e)]));
  }, [push]);

  useEffect(() => {
    if (!status?.loggedIn) return;
    loadPlatforms();
    api.loadLibrary().then(loadPlatforms).catch(() => {});
  }, [status?.loggedIn, loadPlatforms]);

  const shownPlatforms = useMemo(() => visiblePlatforms(platforms), [platforms]);
  const hiddenCount = useMemo(() => hiddenPlatformCount(platforms), [platforms]);
  useEffect(() => { setView((v) => viewAfterPlatformsChange(v, platforms)); }, [platforms]);
  const setPlatformHidden = useCallback((slug: string, hidden: boolean) => setPlatforms((ps) => withHidden(ps, slug, hidden)), []);

  if (fatal) return <div className="center-screen"><div className="card"><h1>Something went wrong</h1><p className="error-text">{fatal}</p></div></div>;
  if (!status) return <div className="center-screen"><div className="spinner" aria-label="Loading" /></div>;

  if (!status.loggedIn) {
    return (
      <>
        <Login onConnected={(s) => { setStatus(s); setView({ kind: "library", platform: null }); }} />
        <Toasts />
      </>
    );
  }

  return (
    <div className="shell">
      <Sidebar
        status={status}
        platforms={shownPlatforms}
        hiddenPlatforms={hiddenCount}
        view={view}
        onView={setView}
        onDisconnected={(s) => { setStatus(s); setPlatforms([]); }}
      />
      <main className="main">
        <ErrorBoundary key={view.kind}>
        {view.kind === "library" && <Library key={view.platform?.id ?? "all"} mode={{ kind: "library", platform: view.platform }} platforms={platforms} onGoEmulators={() => setView({ kind: "emulators" })} onLibraryChanged={loadPlatforms} />}
        {view.kind === "hidden" && <Library key="hidden" mode={{ kind: "hidden" }} platforms={platforms} onGoEmulators={() => setView({ kind: "emulators" })} onLibraryChanged={loadPlatforms} />}
        {view.kind === "installed" && <Library key="installed" mode={{ kind: "installed" }} platforms={platforms} onGoEmulators={() => setView({ kind: "emulators" })} onLibraryChanged={loadPlatforms} />}
        {view.kind === "emulators" && <Emulators platforms={platforms} onChanged={loadPlatforms} onHiddenChange={setPlatformHidden} />}
        {view.kind === "settings" && <Settings status={status} onDisconnected={(s) => { setStatus(s); setPlatforms([]); }} />}
        </ErrorBoundary>
      </main>
      <Toasts />
    </div>
  );
}
