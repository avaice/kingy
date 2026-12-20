// 中身を上下に動かす枠と、スクロールバー（Kingy と同じ 16px、矢印つき）。box の中に .in（中身）と .bar を作る
//
// 大きさを読むとレイアウトのやり直しになり、長い会話では重い。大きさは measure で読んで覚えておき、
// スクロールするときは読まずに、位置を書くだけにする。中身を変えたら render か end を呼ぶ
const LINE = 20;
const REPEAT_DELAY = 400; // 矢印を押したままにしたとき、繰り返し始めるまで（ms）
const REPEAT = 50;

function div(cls: string): HTMLElement {
  const e = document.createElement("div");
  e.className = cls;
  return e;
}

export class Scroller {
  readonly inner: HTMLElement;
  private readonly box: HTMLElement;
  private readonly bar: HTMLElement;
  private readonly track: HTMLElement;
  private readonly thumb: HTMLElement;
  private top = 0;
  private content = 0; // 覚えている大きさ
  private view = 0;
  private space = 0; // つまみが動ける長さ
  private size = 0; // つまみの長さ
  private drag: { y: number; top: number } | null = null;
  private repeat = 0;
  private trackTop = 0;

  constructor(box: HTMLElement) {
    this.box = box;
    this.inner = div("in");
    this.bar = div("bar");
    this.track = div("track");
    this.thumb = div("thumb");
    const up = div("arrow up");
    const down = div("arrow down");
    this.track.append(this.thumb);
    this.bar.append(up, this.track, down);
    box.append(this.inner, this.bar);
    this.hold(up, () => this.to(this.top - LINE));
    this.hold(down, () => this.to(this.top + LINE));
    this.hold(this.track, (e?: MouseEvent) => {
      // つまみの外: 1 画面ずつ、押した位置へ向かって動かす
      const at = (e?.clientY ?? 0) - this.trackTop - this.thumbTop();
      if (at < 0) this.to(this.top - this.view);
      else if (at > this.size) this.to(this.top + this.view);
    });
    box.addEventListener("wheel", (e: WheelEvent) => {
      e.preventDefault();
      this.to(this.top + e.deltaY);
    });
    this.thumb.addEventListener("mousedown", (e: MouseEvent) => {
      e.stopPropagation();
      this.drag = { y: e.clientY, top: this.top };
    });
    document.addEventListener("mousemove", (e: MouseEvent) => {
      if (this.drag && this.space > this.size) this.to(this.drag.top + ((e.clientY - this.drag.y) * this.max()) / (this.space - this.size));
    });
    document.addEventListener("mouseup", () => {
      this.drag = null;
      clearInterval(this.repeat);
      clearTimeout(this.repeat);
    });
  }

  // 押した時点で動かし、押したままなら繰り返す
  private hold(e: HTMLElement, step: (e?: MouseEvent) => void): void {
    e.addEventListener("mousedown", (ev: MouseEvent) => {
      if (ev.button !== 0) return;
      ev.stopPropagation();
      if (e === this.track) this.trackTop = this.track.getBoundingClientRect().top;
      step(ev);
      const y = ev.clientY;
      this.repeat = setTimeout(() => {
        this.repeat = setInterval(() => step({ clientY: y } as MouseEvent), REPEAT);
      }, REPEAT_DELAY);
    });
  }

  max(): number {
    return Math.max(0, this.content - this.view);
  }

  // いちばん下を見ている
  atEnd(): boolean {
    return this.top >= this.max() - 4;
  }

  private thumbTop(): number {
    const max = this.max();
    return max === 0 ? 0 : Math.round(((this.space - this.size) * this.top) / max);
  }

  // 大きさを読み直す（中身や枠の大きさが変わったとき）
  private measure(): void {
    this.content = this.inner.offsetHeight;
    this.view = this.box.clientHeight;
    const on = this.max() > 0;
    if (on !== this.box.classList.contains("bar-on")) {
      this.box.classList.toggle("bar-on", on);
      this.bar.style.display = on ? "flex" : "none";
      this.content = this.inner.offsetHeight; // 幅が変わると、折り返しが変わる
    }
    this.space = this.track.clientHeight;
    this.size = Math.max(16, Math.round((this.space * this.view) / Math.max(1, this.content)));
    this.thumb.style.height = `${this.size}px`;
  }

  to(y: number): void {
    this.top = Math.round(Math.max(0, Math.min(y, this.max())));
    this.inner.style.marginTop = `${-this.top}px`;
    this.thumb.style.top = `${this.thumbTop()}px`;
  }

  render(): void {
    this.measure();
    this.to(this.top);
  }

  end(): void {
    this.measure();
    this.to(Infinity);
  }
}
