import { vi } from "vitest";

// A stand-in for the Tauri side of the app, shared by every test that mounts something talking to it.
// A test file wires it in with the three lines below (vi.mock is hoisted, so it has to be written in
// the test file itself), then says what the backend answers with `backend.answer(...)`:
//
//   vi.mock("@tauri-apps/api/core", async () => (await import("./testing/tauri")).core);
//   vi.mock("@tauri-apps/api/event", async () => (await import("./testing/tauri")).event);
//   vi.mock("@tauri-apps/plugin-dialog", async () => (await import("./testing/tauri")).dialog);   // only if used
//
//   beforeEach(() => { backend.reset(); backend.answer((cmd, args) => ...); });

export type Call = { cmd: string; args: any };
type Handler = (cmd: string, args: any) => unknown;
type Listener = (e: { payload: unknown }) => void;

export const backend = {
  /** every command invoked since the last reset, in order */
  calls: [] as Call[],
  handler: null as Handler | null,
  listeners: new Map<string, Set<Listener>>(),

  /** What the backend answers with: a value, a promise (left pending, if the test wants), or a thrown error. Unanswered commands get null. */
  answer(handler: Handler) {
    backend.handler = handler;
  },
  called(cmd: string): Call[] {
    return backend.calls.filter((c) => c.cmd === cmd);
  },
  count(cmd: string): number {
    return backend.called(cmd).length;
  },
  /** Sends an event, as the backend would, to whoever listens for it. */
  emit(name: string, payload: unknown = null) {
    backend.listeners.get(name)?.forEach((f) => f({ payload }));
  },
  reset() {
    backend.calls.length = 0;
    backend.handler = null;
    backend.listeners.clear();
  },
};

/** `@tauri-apps/api/core` */
export const core = {
  invoke(cmd: string, args?: any): Promise<unknown> {
    backend.calls.push({ cmd, args });
    try {
      return Promise.resolve(backend.handler ? backend.handler(cmd, args) : null);
    } catch (e) {
      return Promise.reject(e);
    }
  },
};

/** `@tauri-apps/api/event` */
export const event = {
  listen(name: string, cb: Listener): Promise<() => void> {
    if (!backend.listeners.has(name)) backend.listeners.set(name, new Set());
    backend.listeners.get(name)!.add(cb);
    return Promise.resolve(() => void backend.listeners.get(name)?.delete(cb));
  },
};

/** `@tauri-apps/plugin-dialog`: nothing under test opens a dialog, it only has to exist. */
export const dialog = { open: vi.fn() };
