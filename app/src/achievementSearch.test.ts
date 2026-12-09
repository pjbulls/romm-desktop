import { describe, expect, it } from "vitest";
import { achievementFacets, foldText, isNarrowed, isMissable, isProgression, queryAchievements, searchAchievements, type AchQuery } from "./format";
import type { Achievement } from "./types";

// This file is where every combination of search, Earned/Locked, Missable and Progression is pinned
// down. The panel's own tests (components/Achievements*.test.tsx) only check that the controls are
// wired to these functions and how the result looks; they don't repeat the combinations.

const ach = (id: number, title: string, description: string, over: Partial<Achievement> = {}): Achievement => ({
  id, title, description, points: 5, kind: "", earned: false, hardcore: false, earned_at: null, badge: null, ...over,
});

const LIST: Achievement[] = [
  ach(1, "Boss Slayer", "Defeat the final boss", { earned: true, kind: "progression" }),
  ach(2, "Pokémon Master", "Catch them all"),
  ach(3, "Secret Room", "Find the hidden room before chapter 3", { kind: "missable" }),
  ach(4, "Last Chance", "Buy the sword before the village burns", { earned: true, kind: "missable" }),
  ach(5, "Speed Run", "Finish in under an hour"),
];
const ids = (l: Achievement[]) => l.map((a) => a.id);
const q = (o: Partial<AchQuery> = {}): AchQuery => ({ status: "all", missable: false, progression: false, text: "", ...o });

const KINDS: Achievement[] = [
  ach(1, "Reach the Castle", "Get to the gates", { kind: "progression", earned: true }),
  ach(2, "Cross the Bridge", "Get over the river", { kind: "progression" }),
  ach(3, "Secret Room", "Find the hidden room", { kind: "missable", earned: true }),
  ach(4, "Ferry Pass", "Take the ferry before chapter 4", { kind: "missable" }),
  ach(5, "Final Boss", "Defeat the final boss", { kind: "win_condition" }),
  ach(6, "Collector", "Gather 100 coins", { earned: true }),
];

describe("foldText", () => {
  it.each<[string, string]>([
    ["Pokémon", "pokemon"],
    ["ÀÉÎõü", "aeiou"],
    ["Plain TEXT 42", "plain text 42"],
  ])("lower-cases and takes accents off: %s → %s", (text, folded) => {
    expect(foldText(text)).toBe(folded);
  });
});

describe("the kind of an achievement", () => {
  // RetroAchievements' types: Missable stands alone; Progression and win conditions are both "the story".
  it.each<[string, boolean, boolean]>([
    ["missable", true, false],
    ["progression", false, true],
    ["win_condition", false, true],
    ["", false, false],
  ])("kind %j: missable %s, progression %s", (kind, missable, progression) => {
    const a = ach(9, "x", "y", { kind });
    expect([isMissable(a), isProgression(a)]).toEqual([missable, progression]);
  });
});

describe("searchAchievements", () => {
  it.each<[string, string, number[]]>([
    ["the title", "slayer", [1]],
    ["the description", "sword", [4]],
    ["any case", "POKEMON", [2]],
    ["accents, typed", "pokémon", [2]],
    ["part of a word", "bos", [1]],
    ["every word, in any order, across title and description", "room hidden", [3]], // "room" in the title, "hidden" in the description
    ["every word, or nothing", "boss sword", []],
    ["a word that isn't there", "zelda", []],
  ])("matches %s: %j", (_what, text, expected) => {
    expect(ids(searchAchievements(LIST, text))).toEqual(expected);
  });

  it.each(["", "   "])("returns the very same list for no words: %j", (text) => {
    expect(searchAchievements(LIST, text)).toBe(LIST);
  });

  it("copes with an achievement that has no description", () => {
    expect(ids(searchAchievements([ach(8, "Untitled", "")], "untitled"))).toEqual([8]);
  });
});

describe("queryAchievements", () => {
  const cases: [name: string, list: Achievement[], query: Partial<AchQuery>, shown: number[]][] = [
    // nothing, or one thing
    ["nothing chosen changes nothing", LIST, {}, [1, 2, 3, 4, 5]],
    ["nothing chosen keeps the untyped ones", KINDS, {}, [1, 2, 3, 4, 5, 6]],
    ["Earned alone", LIST, { status: "earned" }, [1, 4]],
    ["Locked alone", LIST, { status: "locked" }, [2, 3, 5]],
    ["Missable alone", LIST, { missable: true }, [3, 4]],
    ["Missable leaves out the untyped ones and the win condition", KINDS, { missable: true }, [3, 4]],
    ["Progression alone includes the win condition", KINDS, { progression: true }, [1, 2, 5]],

    // a kind with Earned/Locked
    ["Missable + Locked: what you can still miss", LIST, { missable: true, status: "locked" }, [3]],
    ["Missable + Earned", LIST, { missable: true, status: "earned" }, [4]],
    ["Progression + Locked", KINDS, { progression: true, status: "locked" }, [2, 5]],
    ["Progression + Earned", KINDS, { progression: true, status: "earned" }, [1]],

    // both kinds: either one, never nothing (an achievement has one kind)
    ["both kinds show either", KINDS, { missable: true, progression: true }, [1, 2, 3, 4, 5]],
    ["both kinds + Locked", KINDS, { missable: true, progression: true, status: "locked" }, [2, 4, 5]],
    ["both kinds + Earned", KINDS, { missable: true, progression: true, status: "earned" }, [1, 3]],

    // search with the others
    ["a search alone", LIST, { text: "before" }, [3, 4]],
    ["a search + Locked", LIST, { text: "before", status: "locked" }, [3]],
    ["a search + Missable, nothing left", LIST, { text: "boss", missable: true }, []],
    ["a search + Progression", KINDS, { text: "bridge", progression: true }, [2]],
    ["a search + Progression, for a missable one", KINDS, { text: "ferry", progression: true }, []],
    ["a search + both kinds", KINDS, { text: "ferry", progression: true, missable: true }, [4]],
    ["a search + Progression finds a win condition", KINDS, { text: "boss", progression: true }, [5]],
    ["a search + Missable doesn't find a win condition", KINDS, { text: "boss", missable: true }, []],
    ["a search + a kind + the right status", KINDS, { text: "bridge", progression: true, status: "locked" }, [2]],
    ["a search + a kind + the wrong status", KINDS, { text: "bridge", progression: true, status: "earned" }, []],
  ];

  it.each(cases)("%s", (_name, list, query, shown) => {
    expect(ids(queryAchievements(list, q(query)))).toEqual(shown);
  });
});

describe("achievementFacets", () => {
  type Facets = ReturnType<typeof achievementFacets>;
  const cases: [name: string, list: Achievement[], query: Partial<AchQuery>, counts: Partial<Facets>][] = [
    ["nothing narrowing: every status, and both kinds", LIST, {}, { status: { all: 5, earned: 2, locked: 3 }, missable: 2, progression: 1 }],

    // the Earned/Locked counts don't change with the Earned/Locked choice itself
    ["status counts ignore Earned being chosen", KINDS, { status: "earned" }, { status: { all: 6, earned: 3, locked: 3 } }],
    ["status counts ignore Locked being chosen", KINDS, { status: "locked" }, { status: { all: 6, earned: 3, locked: 3 } }],

    // ... but follow the kinds and the search
    ["status counts within Missable only", LIST, { missable: true }, { status: { all: 2, earned: 1, locked: 1 } }],
    ["status counts within Progression only", KINDS, { progression: true }, { status: { all: 3, earned: 1, locked: 2 } }],
    ["status counts within either kind", KINDS, { missable: true, progression: true }, { status: { all: 5, earned: 2, locked: 3 } }],
    ["everything within a search", LIST, { text: "before" }, { status: { all: 2, earned: 1, locked: 1 }, missable: 2, progression: 0 }],
    ["everything within another search", LIST, { text: "boss" }, { status: { all: 1, earned: 1, locked: 0 }, missable: 0, progression: 1 }],

    // each kind's count follows Earned/Locked
    ["Missable count within Locked", LIST, { status: "locked" }, { missable: 1 }],
    ["Missable count within Earned", LIST, { status: "earned" }, { missable: 1 }],
    ["Progression count with nothing chosen", KINDS, {}, { progression: 3 }],
    ["Progression count within Locked", KINDS, { status: "locked" }, { progression: 2 }],
    ["Progression count within Earned", KINDS, { status: "earned" }, { progression: 1 }],

    // ... and each counts on its own, whichever other kind is chosen
    ["Progression counted while Missable is chosen", KINDS, { missable: true }, { progression: 3 }],
    ["Missable counted while Progression is chosen", KINDS, { progression: true }, { missable: 2 }],
    ["both counted while both are chosen", KINDS, { missable: true, progression: true }, { missable: 2, progression: 3 }],

    // ... and follow a search
    ["kinds within a search for the ferry", KINDS, { text: "ferry" }, { missable: 1, progression: 0 }],
    ["kinds within a broad search", KINDS, { text: "the" }, { missable: 2, progression: 3 }],
  ];

  it.each(cases)("%s", (_name, list, query, counts) => {
    expect(achievementFacets(list, q(query))).toMatchObject(counts);
  });

  // The number on each control is what clicking that control would leave on screen.
  const previews: [name: string, list: Achievement[], query: Partial<AchQuery>][] = [
    ["a search and Locked", LIST, { text: "before", status: "locked" }],
    ["a broad search and Locked, on typed achievements", KINDS, { text: "the", status: "locked" }],
    ["Earned", KINDS, { status: "earned" }],
    ["nothing chosen", KINDS, {}],
  ];

  it.each(previews)("each count is what choosing its control would show: %s", (_name, list, base) => {
    const query = q(base);
    const facets = achievementFacets(list, query);
    expect(facets.missable).toBe(queryAchievements(list, { ...query, missable: true }).length);
    expect(facets.progression).toBe(queryAchievements(list, { ...query, progression: true }).length);
    for (const status of ["all", "earned", "locked"] as const) {
      expect(facets.status[status]).toBe(queryAchievements(list, { ...query, status }).length);
    }
  });
});

describe("isNarrowed", () => {
  it.each([
    ["nothing chosen", {}, false],
    ["only Earned/Locked", { status: "locked" }, false],
    ["Missable", { missable: true }, true],
    ["Progression", { progression: true }, true],
    ["a search", { text: "x" }, true],
    ["a blank search", { text: "   " }, false],
  ] as [string, Partial<AchQuery>, boolean][])("%s", (_what, query, narrowed) => {
    expect(isNarrowed(q(query))).toBe(narrowed);
  });
});
