interface Kingy {
  readonly width: number;
  readonly height: number;
  readText(name: string): string;
  fill(x: number, y: number, width: number, height: number, color: number): void;
  text(text: string, x: number, y: number, size: 16 | 24, color: number): number;
  present(): void;
}
declare const kingy: Kingy;

type Color = [red: number, green: number, blue: number];

const mix = (from: Color, to: Color, t: number): number =>
  from.reduce<number>((all, c, i) => (all << 8) | Math.round(c + (to[i] - c) * t), 0);

class Card {
  private line: number;
  readonly x: number;
  readonly y: number;

  constructor(x: number, y: number, width: number, height: number) {
    this.x = x;
    this.y = y;
    this.line = y + 64;
    kingy.fill(x, y, width, height, 0xffffff);
  }

  title(text: string): this {
    kingy.text(text, this.x + 24, this.y + 24, 24, 0x1c1c1e);
    return this;
  }

  row(name: string, value: string, color = 0x1c1c1e): this {
    this.line += 24;
    kingy.text(name, this.x + 24, this.line, 16, 0x6e6e73);
    kingy.text(value, this.x + 160, this.line, 16, color);
    return this;
  }
}

function attempt(f: () => string): string {
  try {
    return f();
  } catch (e: unknown) {
    return `使えません（${(e as Error).message}）`;
  }
}

const { width, height } = kingy;
for (let y = 0; y < height; y += 4) {
  kingy.fill(0, y, width, 4, mix([24, 40, 88], [96, 72, 160], y / height));
}
for (let x = 0; x < width; x += 2) {
  kingy.fill(x, Math.round(height - 48 + Math.sin(x / 40) * 24), 2, 80, 0x4030a0);
}

const note = attempt(() => kingy.readText("note.txt"));
const secret = attempt(() => kingy.readText("key"));

new Card(48, 64, width - 96, 240)
  .title("Kingy3 で動く TypeScript")
  .row("エンジン", "i3engine")
  .row("画面", `${width}×${height}`)
  .row("計算", `√2 = ${Math.sqrt(2)}`)
  .row("自分のファイル", note)
  .row("ほかのフォルダ", secret, 0xc0392b);
kingy.present();

console.log("note:", note);
console.log("secret:", secret);
if (!secret.includes("no such file")) {
  throw new Error("read a file of another folder");
}
