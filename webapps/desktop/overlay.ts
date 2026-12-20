// ほかのウィンドウより前に出す矩形（バー・スタートメニュー・メニューなど）。持ち主ごとに覚えて、まとめてカーネルに渡す
declare const kingy: { overlay(rects: DOMRect[]): void };

const parts = new Map<string, DOMRect[]>();

export function setOverlay(owner: string, rects: DOMRect[]): void {
  parts.set(owner, rects);
  const all: DOMRect[] = [];
  for (const list of parts.values()) all.push(...list);
  kingy.overlay(all);
}
