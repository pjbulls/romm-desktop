import { describe, expect, it } from "vitest";
import { achievement, achievementsView, game, gameDetails, noAchievements, platform } from "./fixtures";

describe("the fixtures", () => {
  it("make an achievementsView whose totals follow from its achievements", () => {
    const v = achievementsView([
      achievement(1, { earned: true, hardcore: true, points: 10 }),
      achievement(2, { earned: true, points: 5 }),
      achievement(3, { points: 20 }),
    ]);
    expect([v.total, v.earned, v.earned_hardcore, v.points_total, v.points_earned]).toEqual([3, 2, 1, 35, 15]);
  });

  it("let a test override any of it, including a total", () => {
    const v = achievementsView([achievement(1)], { total: 99, state: "stale" as never });
    expect([v.total, v.state]).toEqual([99, "stale"]);
  });

  it("make a view of a game with no set", () => {
    const v = noAchievements();
    expect([v.state, v.total, v.achievements]).toEqual(["no_set", 0, []]);
  });

  it("name an achievement after its id unless told its words", () => {
    expect(achievement(4)).toMatchObject({ id: 4, title: "Achievement 4", description: "Do thing 4", earned: false });
  });

  it("override just what a test names", () => {
    expect(game({ id: 3, installed: true })).toMatchObject({ id: 3, installed: true, name: "G", versions: [] });
    expect(platform({ id: 2, hidden: true })).toMatchObject({ id: 2, hidden: true, romCount: 0 });
    expect(gameDetails({ installed: true })).toMatchObject({ installed: true, saves: [] });
  });
});
