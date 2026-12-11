import { act } from "react";

// What React needs to know to batch updates inside `act`, as every jsdom test here relies on.
(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

/** Lets pending promises and timers of the mounted tree settle. */
export const flush = () =>
  act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });

/** Waits, a tick at a time, for `cond`; fails with what is on screen if it never comes true. */
export const until = async (cond: () => boolean, what: string, ms = 3000) => {
  const end = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}\n${document.body.innerHTML.slice(0, 600)}`);
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
};

export const q = <T extends Element>(css: string) => document.querySelector<T>(css);
