import { beforeEach, describe, expect, it } from "vitest";
import { backend, core, event } from "./tauri";

// The fake backend is what a dozen tests lean on, so it gets its own checks: a test that passes
// because the fake silently did nothing is worse than no test.

beforeEach(() => backend.reset());

describe("the fake backend", () => {
  it("answers null until told otherwise, and records what was asked", async () => {
    expect(await core.invoke("status", { a: 1 })).toBeNull();
    expect(backend.calls).toEqual([{ cmd: "status", args: { a: 1 } }]);
  });

  it("answers with what it is told: a value, a promise, or an error", async () => {
    backend.answer((cmd) => {
      if (cmd === "plain") return 7;
      if (cmd === "later") return Promise.resolve("ok");
      throw new Error(`unexpected ${cmd}`);
    });
    expect(await core.invoke("plain")).toBe(7);
    expect(await core.invoke("later")).toBe("ok");
    await expect(core.invoke("other")).rejects.toThrow("unexpected other");
  });

  it("hands a promise it is given on as it is, so a test can leave it pending", async () => {
    let settle!: (v: string) => void;
    backend.answer(() => new Promise<string>((r) => (settle = r)));
    let got: unknown = "not yet";
    const asked = core.invoke("slow").then((v) => (got = v));
    await Promise.resolve();
    expect(got).toBe("not yet");
    settle("now");
    await asked;
    expect(got).toBe("now");
  });

  it("passes the command and its arguments to the answer", async () => {
    backend.answer((cmd, args) => ({ cmd, args }));
    expect(await core.invoke("save", { x: 1 })).toEqual({ cmd: "save", args: { x: 1 } });
  });

  it("lists and counts calls by command, in order", async () => {
    await core.invoke("a", 1);
    await core.invoke("b");
    await core.invoke("a", 2);
    expect(backend.count("a")).toBe(2);
    expect(backend.called("a").map((c) => c.args)).toEqual([1, 2]);
    expect(backend.calls.map((c) => c.cmd)).toEqual(["a", "b", "a"]);
    expect(backend.count("never")).toBe(0);
  });

  it("sends events to those listening for that name until they stop", async () => {
    const seen: unknown[] = [];
    const stop = await event.listen("tick", (e) => seen.push(e.payload));
    await event.listen("other", () => seen.push("wrong name"));
    backend.emit("tick", 1);
    backend.emit("tick");
    stop();
    backend.emit("tick", 3);
    expect(seen).toEqual([1, null]);
  });

  it("forgets calls, the answer and the listeners on reset", async () => {
    backend.answer(() => "x");
    await core.invoke("a");
    const seen: unknown[] = [];
    await event.listen("tick", (e) => seen.push(e.payload));
    backend.reset();
    expect(backend.calls).toEqual([]);
    expect(await core.invoke("a")).toBeNull();
    backend.emit("tick", 1);
    expect(seen).toEqual([]);
  });
});
