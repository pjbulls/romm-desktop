// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AchievementsView, Game } from "../types";

vi.mock("@tauri-apps/api/core", async () => (await import("../testing/tauri")).core);
vi.mock("@tauri-apps/api/event", async () => (await import("../testing/tauri")).event);

import { flush } from "../testing/dom";
import { achievement, achievementsView, game as aGame } from "../testing/fixtures";
import { backend } from "../testing/tauri";
import { StoreProvider } from "../store";
import { Achievements } from "./Achievements";

// three achievements, the first `earned` of them earned
const view = (earned: number): AchievementsView =>
  achievementsView([1, 2, 3].map((i) => achievement(i, { title: `Ach ${i}`, description: "", earned: i <= earned })));
const game = (id: number): Game => aGame({ id });

let root: Root | null = null;
const text = () => document.body.textContent ?? "";
const rows = () => document.querySelectorAll("[data-testid=achievement]").length;
const earned = () => document.querySelectorAll("[data-testid=achievement].earned").length;
const reads = () => backend.count("achievements");

const answer = (n: number, v: AchievementsView) => act(async () => { asked[n].resolve(v); await Promise.resolve(); });
const fail = (n: number) => act(async () => { asked[n].reject("server down"); await Promise.resolve(); });
const refreshed = () => act(async () => { backend.emit("romm://achievements"); });

async function mount(g = game(1)) {
  root = createRoot(document.getElementById("root")!);
  await act(async () => { root!.render(<StoreProvider><Achievements game={g} /></StoreProvider>); });
  await flush();
}
async function rerender(g: Game) {
  await act(async () => { root!.render(<StoreProvider><Achievements game={g} /></StoreProvider>); });
  await flush();
}

// every read of the set the backend was asked for, left pending until a test answers it
let asked: { resolve: (v: unknown) => void; reject: (e: unknown) => void }[];
beforeEach(() => {
  backend.reset();
  asked = [];
  backend.answer((cmd) => (cmd === "achievements" ? new Promise((resolve, reject) => asked.push({ resolve, reject })) : null));
  document.body.innerHTML = '<div id="root"></div>';
});
afterEach(async () => {
  if (root) await act(async () => root!.unmount());
  root = null;
});

describe("an open panel after the backend re-pulled RetroAchievements progress", () => {
  it("reads again and shows the new progress", async () => {
    await mount();
    await answer(0, view(0));
    expect(earned()).toBe(0);

    await refreshed();
    expect(reads()).toBe(2);
    await answer(1, view(2));
    expect(earned()).toBe(2);
  });

  it("keeps showing what it had while the new answer is on its way", async () => {
    await mount();
    await answer(0, view(1));

    await refreshed();
    expect(rows()).toBe(3);
    expect(text()).not.toContain("Loading");
    expect(earned()).toBe(1);

    await answer(1, view(3));
    expect(earned()).toBe(3);
  });

  it("keeps what it had, without an error, if the reload fails", async () => {
    await mount();
    await answer(0, view(1));

    await refreshed();
    await fail(1);
    expect(rows()).toBe(3);
    expect(earned()).toBe(1);
    expect(document.querySelector("[role=alert]")).toBeNull();
  });

  it("never lets an older answer replace a newer one that arrived first", async () => {
    await mount(); // read 0 is still out, with the old progress
    await refreshed(); // read 1 starts, after the refresh
    await answer(1, view(2));
    await answer(0, view(0)); // the slow first read finally lands
    expect(earned()).toBe(2);
  });

  it("still shows the first read if the reload is the one that fails", async () => {
    await mount();
    await refreshed();
    await fail(1);
    await answer(0, view(1));
    expect(earned()).toBe(1);
  });

  it("does not read twice when the game changes after a refresh", async () => {
    await mount();
    await answer(0, view(0));
    await refreshed();
    await answer(1, view(1));
    expect(reads()).toBe(2);

    await rerender(game(2)); // another version of the game: one read for it, not two
    expect(reads()).toBe(3);
  });

  it("ignores the announcement when its answer arrives for a game that is no longer shown", async () => {
    await mount(game(1));
    await answer(0, view(0));
    await refreshed(); // read 1, for game 1
    await rerender(game(2)); // read 2, for game 2
    await answer(2, view(3));
    await answer(1, view(1)); // game 1's late answer must not replace game 2's
    expect(earned()).toBe(3);
  });

  it("does nothing until it hears the announcement", async () => {
    await mount();
    await answer(0, view(0));
    await flush();
    expect(reads()).toBe(1);
  });
});
