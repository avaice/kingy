// MIDI を鳴らしている間の、チャンネルごとの様子（音色・メーター・鍵盤・コード）を canvas に描く。
// 毎回は変わった所だけを描き直す

export interface Channel {
  used: boolean; program: number; level: number; volume: number; expression: number; pan: number;
  reverb: number; chorus: number; modulation: number; bend: number; sustain: boolean; notes: number[];
}

// 色は crates/ui/src/skin.rs
const INK = "#1a1c20";
const OFF_INK = "#9aa0aa";
const MUTED = "#666c78";
const CONTENT = "#ffffff";
const LINE = "#8a909b";
const HEAD = "#eceef1";
const HEAD_LINE = "#b9bec7";
const TRACK = "#d3d7dd";
const ACCENT = "#2460b9";
const LOUD = "#d99a1e";
const RED = "#cf3a2b";
const BLACK_KEY = "#454b57";
const FONT = "12px sans-serif";

const WHITE_KEYS = 75; // 鍵 0〜127 の白鍵の数
const TITLES = ["Lv", "Vol", "Exp", "Pan", "Rev", "Cho", "Mod", "Bnd", "Sus"];
const HEADER = 20;
const GAP = 4;
const LEVEL = 40;
const METER = 24;
const NAME = 28;  // 音色の名前の左端
const CHORD = 64; // コード名の幅

// 全部の列と 16 チャンネルが収まる canvas の大きさ
export const SIZE = {
  width: NAME + 132 + GAP + LEVEL + 8 * (METER + GAP) + GAP + WHITE_KEYS * 4 + CHORD + 6 + 1,
  height: 2 + HEADER + 16 * 20,
};

interface Layout {
  width: number; height: number; row: number; meters: number; columns: number;
  keys: number; keysWidth: number; chord: number; // chord が 0 なら、コード名を書かない
}

function layout(width: number, height: number): Layout {
  const meters = NAME + 132 + GAP;
  const span = (columns: number): number => LEVEL + columns * (METER + GAP);
  const rest = (columns: number, chord: number): number => width - 1 - (meters + span(columns) + GAP + chord + 6);
  const [columns, chord] = [[8, CHORD], [5, CHORD], [5, 0], [0, 0]].find(([c, w]) => rest(c, w) >= WHITE_KEYS * 3) ?? [0, 0];
  const keys = meters + span(columns) + GAP;
  const keysWidth = Math.max(WHITE_KEYS * 2, Math.min(rest(columns, chord), WHITE_KEYS * 12));
  const row = Math.max(12, Math.min(24, Math.floor((height - 2 - HEADER) / 16)));
  return { width, height, row, meters, columns, keys, keysWidth, chord: chord > 0 ? keys + keysWidth + GAP : 0 };
}

const lit = (notes: number[], key: number): boolean => ((notes[key >> 5] >>> (key & 31)) & 1) !== 0;
const isBlack = (key: number): boolean => [1, 3, 6, 8, 10].includes(key % 12);
const WHITE_INDEX = [0, 0, 1, 1, 2, 3, 3, 4, 4, 5, 5, 6];
// 白鍵の番号（黒鍵は、すぐ左の白鍵の番号）
const whiteIndex = (key: number): number => Math.floor(key / 12) * 7 + WHITE_INDEX[key % 12];

const NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const mask = (intervals: number[]): number => intervals.reduce((m, i) => m | (1 << i), 0);
// 根音からの音程の組み合わせ → コード名の後ろに付ける記号
const CHORDS: [number, string][] = [
  [mask([0, 7]), "(Power)"], [mask([0, 4, 7]), ""], [mask([0, 3, 7]), "m"], [mask([0, 3, 6]), "dim"],
  [mask([0, 4, 8]), "aug"], [mask([0, 5, 7]), "sus4"], [mask([0, 2, 7]), "sus2"], [mask([0, 4, 7, 10]), "7"],
  [mask([0, 4, 7, 11]), "M7"], [mask([0, 3, 7, 10]), "m7"], [mask([0, 3, 7, 11]), "mM7"], [mask([0, 3, 6, 10]), "m7b5"],
  [mask([0, 3, 6, 9]), "dim7"], [mask([0, 4, 7, 9]), "6"], [mask([0, 3, 7, 9]), "m6"], [mask([0, 5, 7, 10]), "7sus4"],
  [mask([0, 4, 8, 10]), "aug7"], [mask([0, 2, 4, 7]), "add9"], [mask([0, 2, 3, 7]), "madd9"], [mask([0, 2, 5, 7]), "sus4(9)"],
  [mask([0, 2, 4, 7, 10]), "9"], [mask([0, 2, 4, 7, 11]), "M9"], [mask([0, 2, 3, 7, 10]), "m9"], [mask([0, 2, 5, 7, 10]), "9sus4"],
];

// 鳴っている鍵から、コード名と根音（0 = C）を求める。1 音のときは音名。なければ null
function chord(notes: number[]): [string, number] | null {
  let bass = -1;
  let classes = 0;
  for (let key = 0; key < 128; key++) {
    if (!lit(notes, key)) continue;
    if (bass < 0) bass = key % 12;
    classes |= 1 << (key % 12);
  }
  if (bass < 0) return null;
  const count = NAMES.filter((_, c) => (classes >> c) & 1).length;
  if (count === 1) return [NAMES[bass], bass];
  const roots = [bass, ...NAMES.map((_, c) => c).filter((c) => c !== bass && (classes >> c) & 1)];
  for (const root of roots) {
    const relative = ((classes >> root) | (classes << (12 - root))) & 0xfff;
    const found = CHORDS.find(([m]) => m === relative);
    if (found) return [NAMES[root] + found[1] + (root === bass ? "" : "/" + NAMES[bass]), root];
  }
  return null;
}

function drumKit(program: number): string {
  const kits: Record<number, string> = {
    0: "Standard Kit", 8: "Room Kit", 16: "Power Kit", 24: "Electronic Kit", 25: "TR-808 Kit",
    32: "Jazz Kit", 40: "Brush Kit", 48: "Orchestra Kit", 56: "SFX Kit",
  };
  return kits[program] ?? "Drum Kit";
}

const INSTRUMENTS = [
  "Grand Piano", "Bright Piano", "E.Grand Piano", "Honky-tonk Piano", "E.Piano 1", "E.Piano 2", "Harpsichord", "Clavinet",
  "Celesta", "Glockenspiel", "Music Box", "Vibraphone", "Marimba", "Xylophone", "Tubular Bells", "Dulcimer",
  "Drawbar Organ", "Perc. Organ", "Rock Organ", "Church Organ", "Reed Organ", "Accordion", "Harmonica", "Tango Accordion",
  "Nylon Guitar", "Steel Guitar", "Jazz Guitar", "Clean Guitar", "Muted Guitar", "Overdrive Gtr", "Distortion Gtr", "Gtr Harmonics",
  "Acoustic Bass", "Finger Bass", "Pick Bass", "Fretless Bass", "Slap Bass 1", "Slap Bass 2", "Synth Bass 1", "Synth Bass 2",
  "Violin", "Viola", "Cello", "Contrabass", "Tremolo Strings", "Pizzicato Str.", "Harp", "Timpani",
  "Strings 1", "Strings 2", "Synth Strings 1", "Synth Strings 2", "Choir Aahs", "Voice Oohs", "Synth Voice", "Orchestra Hit",
  "Trumpet", "Trombone", "Tuba", "Muted Trumpet", "French Horn", "Brass Section", "Synth Brass 1", "Synth Brass 2",
  "Soprano Sax", "Alto Sax", "Tenor Sax", "Baritone Sax", "Oboe", "English Horn", "Bassoon", "Clarinet",
  "Piccolo", "Flute", "Recorder", "Pan Flute", "Blown Bottle", "Shakuhachi", "Whistle", "Ocarina",
  "Square Lead", "Saw Lead", "Calliope Lead", "Chiff Lead", "Charang Lead", "Voice Lead", "Fifths Lead", "Bass+Lead",
  "New Age Pad", "Warm Pad", "Polysynth Pad", "Choir Pad", "Bowed Pad", "Metallic Pad", "Halo Pad", "Sweep Pad",
  "Rain", "Soundtrack", "Crystal", "Atmosphere", "Brightness", "Goblins", "Echoes", "Sci-Fi",
  "Sitar", "Banjo", "Shamisen", "Koto", "Kalimba", "Bag Pipe", "Fiddle", "Shanai",
  "Tinkle Bell", "Agogo", "Steel Drums", "Woodblock", "Taiko Drum", "Melodic Tom", "Synth Drum", "Reverse Cymbal",
  "Gtr Fret Noise", "Breath Noise", "Seashore", "Bird Tweet", "Telephone Ring", "Helicopter", "Applause", "Gunshot",
];

// 幅 size のメーターで塗る所。[左端, 右端, 色]（画素）の並び
function meter(ch: Channel, column: number, size: number): [number, number, string][] {
  if (!ch.used) return [];
  const part = (from: number, to: number, color: string): [number, number, string] =>
    [Math.floor((size * from) / 255), Math.min(size, Math.floor((size * to) / 255)), color];
  const ratio = (v: number): [number, number, string][] => [part(0, Math.floor((v * 255) / 127), ACCENT)];
  // 真ん中が 0 の値は、位置に印を付ける
  const mark = (v: number, range: number): [number, number, string][] => {
    const at = Math.floor(((size - 3) * Math.max(0, Math.min(2 * range, v + range))) / (2 * range));
    return [[at, at + 3, ACCENT]];
  };
  switch (column) {
    case 0: return [part(0, Math.min(ch.level, 150), ACCENT), part(150, Math.max(150, Math.min(ch.level, 210)), LOUD), part(210, Math.max(ch.level, 210), RED)];
    case 1: return ratio(ch.volume);
    case 2: return ratio(ch.expression);
    case 3: return mark(ch.pan, 63);
    case 4: return ratio(ch.reverb);
    case 5: return ratio(ch.chorus);
    case 6: return ratio(ch.modulation);
    case 7: return mark(ch.bend, 8192);
    default: return [part(0, ch.sustain ? 255 : 0, ACCENT)];
  }
}

export function createView(canvas: HTMLCanvasElement): { resize(): void; draw(channels: Channel[]): void } {
  const ctx = canvas.getContext("2d") as CanvasRenderingContext2D;
  let box = layout(0, 0);
  let shown: (Channel | null)[] = []; // 最後に描いた様子（null は行ごと描き直す）
  let roots: number[] = [];           // 最後に描いたコードの根音（-1 はなし）

  const rect = (x: number, y: number, w: number, h: number, color: string): void => {
    ctx.fillStyle = color;
    ctx.fillRect(x, y, w, h);
  };
  const text = (s: string, x: number, y: number, color: string): void => {
    ctx.fillStyle = color;
    ctx.fillText(s, x, y);
  };
  const top = (index: number): number => 1 + HEADER + index * box.row;
  const middle = (index: number): number => top(index) + box.row / 2;
  // 鍵盤の枠の内側
  const keyArea = (index: number): [number, number, number, number] => {
    const h = Math.max(4, box.row - 4);
    return [box.keys + 1, top(index) + 3, box.keysWidth - 2, h - 2];
  };
  const edge = (x: number, w: number, i: number): number => x + Math.floor((i * w) / WHITE_KEYS); // 白鍵 i の左端

  function header(): void {
    rect(0, 0, box.width, box.height, LINE);
    rect(1, 1, box.width - 2, box.height - 2, CONTENT);
    rect(1, 1, box.width - 2, HEADER - 1, HEAD);
    rect(1, HEADER, box.width - 2, 1, HEAD_LINE);
    text("Instrument", NAME, 1 + HEADER / 2, INK);
    let at = box.meters;
    for (let column = 0; column <= box.columns; column++) {
      text(TITLES[column], at, 1 + HEADER / 2, INK);
      at += (column === 0 ? LEVEL : METER) + GAP;
    }
  }

  // 1 つの鍵を、今の様子で塗る
  function key(index: number, k: number, ch: Channel, root: number): void {
    const [x, y, w, h] = keyArea(index);
    const on = ch.used && lit(ch.notes, k);
    const color = on ? (k % 12 === root ? RED : ACCENT) : "";
    if (isBlack(k)) {
      const bw = Math.max(1, Math.floor((Math.floor(w / WHITE_KEYS) * 2) / 3));
      const left = edge(x, w, whiteIndex(k) + 1) - Math.floor(bw / 2);
      rect(left, y, bw, Math.floor((h * 3) / 5), color || (ch.used ? BLACK_KEY : HEAD_LINE));
      return;
    }
    const i = whiteIndex(k);
    const left = edge(x, w, i) + (i > 0 ? 1 : 0); // 左の 1px は鍵の境目
    rect(left, y, edge(x, w, i + 1) - left, h, color || (ch.used ? CONTENT : HEAD));
    // 白鍵に乗っている黒鍵を描き直す
    if (k > 0 && isBlack(k - 1)) key(index, k - 1, ch, root);
    if (k < 127 && isBlack(k + 1)) key(index, k + 1, ch, root);
  }

  function keyboard(index: number, ch: Channel, root: number): void {
    const [x, y, w, h] = keyArea(index);
    rect(x - 1, y - 1, w + 2, h + 2, ch.used ? LINE : HEAD_LINE);
    rect(x, y, w, h, ch.used ? CONTENT : HEAD);
    for (let i = 1; i < WHITE_KEYS; i++) rect(edge(x, w, i), y, 1, h, HEAD_LINE);
    for (let k = 0; k < 128; k++) {
      if (isBlack(k) || (ch.used && !isBlack(k) && lit(ch.notes, k))) key(index, k, ch, root);
    }
  }

  function meters(index: number, ch: Channel, old: Channel | null): void {
    const bar = Math.max(4, box.row - 8);
    const y = top(index) + Math.floor((box.row - bar) / 2);
    let at = box.meters;
    for (let column = 0; column <= box.columns; column++) {
      const size = column === 0 ? LEVEL : METER;
      const fills = meter(ch, column, size);
      const before = old === null ? null : meter(old, column, size);
      if (before === null || fills.length !== before.length || fills.some((f, i) => f[0] !== before[i][0] || f[1] !== before[i][1])) {
        rect(at, y, size, bar, TRACK);
        for (const [a, b, color] of fills) if (b > a) rect(at + a, y, b - a, bar, color);
      }
      at += size + GAP;
    }
  }

  function name(index: number, ch: Channel): void {
    rect(NAME, top(index), box.meters - NAME - GAP, box.row, CONTENT);
    if (!ch.used) return;
    const title = index === 9 ? drumKit(ch.program) : INSTRUMENTS[ch.program & 127];
    text(`${String(ch.program + 1).padStart(3, "0")} ${title}`, NAME, middle(index), INK);
  }

  function chordName(index: number, found: [string, number] | null): void {
    if (box.chord === 0) return;
    rect(box.chord, top(index), box.width - 1 - box.chord, box.row, CONTENT);
    if (found) text(found[0], box.chord, middle(index), ACCENT);
  }

  function row(index: number, ch: Channel): void {
    const old = shown[index];
    const found = ch.used && index !== 9 ? chord(ch.notes) : null;
    const root = found ? found[1] : -1;
    if (old === null || old.used !== ch.used) {
      rect(1, top(index), box.width - 2, box.row, CONTENT);
      text(String(index + 1).padStart(2, "0"), 6, middle(index), ch.used ? MUTED : OFF_INK);
      name(index, ch);
      meters(index, ch, null);
      keyboard(index, ch, root);
      chordName(index, found);
    } else {
      if (old.program !== ch.program) name(index, ch);
      meters(index, ch, old);
      if (root !== roots[index]) {
        // 根音が変わると、鳴っている鍵の色が変わる
        for (let k = 0; k < 128; k++) if (lit(ch.notes, k) || lit(old.notes, k)) key(index, k, ch, root);
      } else {
        for (let k = 0; k < 128; k++) if (lit(ch.notes, k) !== lit(old.notes, k)) key(index, k, ch, root);
      }
      if (old.notes.some((word, i) => word !== ch.notes[i])) chordName(index, found);
    }
    shown[index] = ch;
    roots[index] = root;
  }

  return {
    // 要素の大きさに合わせて、全部描き直す
    resize(): void {
      canvas.width = canvas.clientWidth;
      canvas.height = canvas.clientHeight;
      box = layout(canvas.width, canvas.height);
      ctx.font = FONT;
      ctx.textBaseline = "middle";
      header();
      shown = new Array(16).fill(null);
      roots = new Array(16).fill(-1);
    },
    draw(channels: Channel[]): void {
      channels.forEach((ch, index) => {
        if (top(index) + box.row <= box.height - 1) row(index, ch);
      });
    },
  };
}
