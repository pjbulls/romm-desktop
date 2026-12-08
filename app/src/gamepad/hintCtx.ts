export interface HintCtx {
  kind: "osk" | "dialog" | "card" | "text" | "generic";
  primary: "" | "Play" | "Install";
  toasts: boolean;
  tabs: boolean;
}

export function sameHint(a: HintCtx, b: HintCtx): boolean {
  return (Object.keys(a) as (keyof HintCtx)[]).every((k) => a[k] === b[k]);
}
