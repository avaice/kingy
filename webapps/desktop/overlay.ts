// ほかのウィンドウより前に出す矩形（バー・スタートメニュー・メニューなど）。持ち主ごとに覚えて、まとめてカーネルに渡す
// glass が真の矩形は、後ろをぼかして透かす
export interface Area { x: number; y: number; width: number; height: number; glass?: boolean }
declare const kingy: { overlay(rects: Area[]): void };

const parts = new Map<string, Area[]>();

export function setOverlay(owner: string, rects: Area[]): void {
  parts.set(owner, rects);
  const all: Area[] = [];
  for (const list of parts.values()) all.push(...list);
  kingy.overlay(all);
}
