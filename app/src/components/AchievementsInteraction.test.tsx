// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Achievement, AchievementsView, Game } from "../types";

vi.mock("@tauri-apps/api/core", async () => (await import("../testing/tauri")).core);
vi.mock("@tauri-apps/api/event", async () => (await import("../testing/tauri")).event);

import { flush, q } from "../testing/dom";
import { achievementsView, game as aGame, titled as ach } from "../testing/fixtures";
import { backend } from "../testing/tauri";
import { StoreProvider } from "../store";
import { Achievements } from "./Achievements";

const SET: Achievement[] = [
  ach(1, "First Steps", "Leave the village"),
  ach(2, "Boss Rush", "Beat every boss in one run"),
  ach(3, "Secret Room", "Find the hidden room; the boss never mentions it", { kind: "missable" }),
  ach(4, "Collector", "Gather 100 coins"),
  ach(5, "Pokémon Fan", "Meet the mascot"),
  ach(6, "Speed Run", "Finish in an hour"),
  ach(7, "Last Chance", "Buy the sword before the village burns", { kind: "missable", earned: true }),
  ach(8, "Treasure", "Open every chest"),
  ach(9, "Fisher", "Catch a golden fish"),
  ach(10, "Ferry Pass", "Take the ferry before chapter 4", { kind: "missable" }),
  ach(11, "Final Boss", "Defeat the final boss", { kind: "win_condition" }),
  ach(12, "Perfectionist", "Everything else"),
];

const view = (achievements = SET): AchievementsView => achievementsView(achievements);
const game = (id: number): Game => aGame({ id });

let root: Root | null = null;
const rows = () => document.querySelectorAll("[data-testid=achievement]").length;
const titles = () => [...document.querySelectorAll(".ach-title")].map((e) => e.textContent);
const text = () => document.body.textContent ?? "";

async function mount(g = game(1)) {
  root = createRoot(document.getElementById("root")!);
  await act(async () => { root!.render(<StoreProvider><Achievements game={g} /></StoreProvider>); });
  await flush();
}
async function rerender(g: Game) {
  await act(async () => { root!.render(<StoreProvider><Achievements game={g} /></StoreProvider>); });
  await flush();
}
async function type(value: string) {
  const input = q<HTMLInputElement>("[data-testid=ach-search]")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const click = (css: string) => act(async () => { q<HTMLElement>(css)!.click(); });
const pressed = (id: string) => q(`[data-testid=${id}]`)!.getAttribute("aria-pressed");
const escape = (el: Element) => act(async () => { el.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });

let shown: AchievementsView; // what the backend says the set looks like
beforeEach(() => {
  backend.reset();
  shown = view();
  backend.answer((cmd) => (cmd === "achievements" ? shown : null));
  document.body.innerHTML = '<div id="root"></div>';
});
afterEach(async () => {
  if (root) await act(async () => root!.unmount());
  root = null;
});

// Wiring only: each control does its job in the panel, and the panel resets when it should. Which
// achievements a combination of controls leaves in the list is pinned down, once, in
// ../achievementSearch.test.ts; how it looks for given props is in AchievementsSearch.test.tsx.
describe("searching and filtering achievements in the panel", () => {
  it("starts with the preview and no narrowing", async () => {
    await mount();
    expect(rows()).toBe(8);
    expect(text()).toContain("Show all 12");
    expect(q("[data-testid=ach-showing]")).toBeNull();
  });

  it("narrows as you type, by title and by description", async () => {
    await mount();
    await type("boss");
    expect(titles()).toEqual(["Boss Rush", "Secret Room", "Final Boss"]); // 3's description mentions the boss
    expect(text()).toContain("Showing 3 of 12");
    await type("golden");
    expect(titles()).toEqual(["Fisher"]);
  });

  it("shows only the missable ones from the toggle, and un-toggles", async () => {
    await mount();
    await click("[data-testid=ach-filter-missable]");
    expect(titles()).toEqual(["Secret Room", "Last Chance", "Ferry Pass"]);
    expect(q("[data-testid=ach-filter-missable]")!.getAttribute("aria-pressed")).toBe("true");
    await click("[data-testid=ach-filter-missable]");
    expect(rows()).toBe(8);
  });

  it("says nothing matches, and Clear brings everything back", async () => {
    await mount();
    await click("[data-testid=ach-filter-missable]");
    await click("[data-testid=ach-filter-progression]");
    await click("[data-testid=ach-filter-earned]");
    await type("ferry"); // missable, but locked
    expect(rows()).toBe(0);
    expect(text()).toContain("No achievements match.");
    await click("[data-testid=ach-clear]");
    expect(q<HTMLInputElement>("[data-testid=ach-search]")!.value).toBe("");
    expect(["ach-filter-missable", "ach-filter-progression", "ach-filter-earned", "ach-filter-locked"].map(pressed)).toEqual(["false", "false", "false", "false"]);
    expect(rows()).toBe(8);
  });

  it("collapses 'Show all' again when the narrowing changes", async () => {
    await mount();
    await click("[data-testid=ach-more]");
    expect(rows()).toBe(12);
    await type("a");
    expect(q("[data-testid=ach-more]")?.textContent ?? "").not.toBe("Show fewer");
  });
});

const KIND_SET: Achievement[] = [
  ach(1, "Reach the Castle", "Get to the gates", { kind: "progression", earned: true }),
  ach(2, "Cross the Bridge", "Get over the river", { kind: "progression" }),
  ach(3, "Defeat the Warden", "Beat the warden", { kind: "win_condition" }),
  ach(4, "Secret Room", "Find the hidden room", { kind: "missable" }),
  ach(5, "Last Chance", "Buy the sword", { kind: "missable", earned: true }),
  ach(6, "Collector", "Gather coins"),
];

describe("the progression toggle in the panel", () => {
  beforeEach(() => { shown = view(KIND_SET); });

  it("shows only the progression ones, and un-toggles", async () => {
    await mount();
    await click("[data-testid=ach-filter-progression]");
    expect(titles()).toEqual(["Reach the Castle", "Cross the Bridge", "Defeat the Warden"]);
    expect(pressed("ach-filter-progression")).toBe("true");
    expect(text()).toContain("Showing 3 of 6");
    await click("[data-testid=ach-filter-progression]");
    expect(rows()).toBe(6);
    expect(pressed("ach-filter-progression")).toBe("false");
  });

  it("works on its own when Missable is on too, and the other way round", async () => {
    await mount();
    await click("[data-testid=ach-filter-progression]");
    await click("[data-testid=ach-filter-missable]");
    expect([pressed("ach-filter-progression"), pressed("ach-filter-missable")]).toEqual(["true", "true"]);
    await click("[data-testid=ach-filter-progression]");
    expect(titles()).toEqual(["Secret Room", "Last Chance"]);
    expect([pressed("ach-filter-progression"), pressed("ach-filter-missable")]).toEqual(["false", "true"]);
  });
});

describe("the earned/locked toggles in the panel", () => {
  const earned = "[data-testid=ach-filter-earned]";
  const locked = "[data-testid=ach-filter-locked]";
  const both = () => [pressed("ach-filter-earned"), pressed("ach-filter-locked")];
  const EARNED = ["Reach the Castle", "Last Chance"];
  const LOCKED = ["Cross the Bridge", "Defeat the Warden", "Secret Room", "Collector"];
  beforeEach(() => { shown = view(KIND_SET); });

  it("turns Earned on and off", async () => {
    await mount();
    await click(earned);
    expect(titles()).toEqual(EARNED);
    expect(both()).toEqual(["true", "false"]);
    await click(earned);
    expect(both()).toEqual(["false", "false"]);
    expect(rows()).toBe(6);
  });

  it("switches between Earned and Locked, never both at once", async () => {
    await mount();
    await click(earned);
    await click(locked);
    expect(both()).toEqual(["false", "true"]);
    expect(titles()).toEqual(LOCKED);
    await click(earned);
    expect(both()).toEqual(["true", "false"]);
    expect(titles()).toEqual(EARNED);
    await click(earned);
    expect(both()).toEqual(["false", "false"]);
    expect(rows()).toBe(6);
  });

  it("leaves the search and the kind toggles as they were when it turns off", async () => {
    await mount();
    await click("[data-testid=ach-filter-progression]");
    await click(earned);
    expect(titles()).toEqual(["Reach the Castle"]);
    await click(earned);
    expect(titles()).toEqual(["Reach the Castle", "Cross the Bridge", "Defeat the Warden"]);
    expect(pressed("ach-filter-progression")).toBe("true");
    await type("bridge");
    await click(locked);
    expect(titles()).toEqual(["Cross the Bridge"]);
    await click(locked);
    expect(titles()).toEqual(["Cross the Bridge"]);
    expect(pressed("ach-filter-progression")).toBe("true");
  });

  it("is how you get back from an empty Earned list", async () => {
    shown = view([ach(1, "First", "One"), ach(2, "Second", "Two")]); // nothing earned
    await mount();
    await click(earned);
    expect(rows()).toBe(0);
    expect(text()).toContain("Nothing earned yet.");
    await click(earned);
    expect(rows()).toBe(2);
    expect(text()).not.toContain("Nothing earned yet.");
  });
});

describe("Escape in the search box", () => {
  it("clears the search and does not reach the drawer's own Escape handler", async () => {
    const closes = vi.fn();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && closes(); // what the drawer does, on window
    window.addEventListener("keydown", onKey);
    try {
      await mount();
      await type("boss");
      const input = q<HTMLInputElement>("[data-testid=ach-search]")!;
      await escape(input);
      expect(input.value).toBe("");
      expect(rows()).toBe(8);
      expect(closes).not.toHaveBeenCalled();
      await escape(input);
      expect(closes).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener("keydown", onKey);
    }
  });
});

describe("switching to another game or version", () => {
  it("starts the new one from scratch", async () => {
    await mount(game(1));
    await click("[data-testid=ach-filter-missable]");
    await click("[data-testid=ach-filter-progression]");
    await type("boss");
    expect(titles()).toEqual(["Secret Room", "Final Boss"]);
    await rerender(game(2));
    expect(q<HTMLInputElement>("[data-testid=ach-search]")!.value).toBe("");
    expect(pressed("ach-filter-missable")).toBe("false");
    expect(pressed("ach-filter-progression")).toBe("false");
    expect(rows()).toBe(8);
    expect(backend.count("achievements")).toBe(2);
  });
});
