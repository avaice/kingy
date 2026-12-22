// アラームの設定。FILE に JSON で保存する
export interface Alarm {
  time: string;   // "07:00"
  days: number[]; // 鳴らす曜日（0 が日曜）。空なら 1 回だけ鳴らして、オフにする
  name: string;
  on: boolean;
}

declare const kingy: {
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
};

const DIR = "appdata/clock";
const FILE = `${DIR}/alarms.json`;

// "7:00"・"0700"・全角の数字も受け付けて、"07:00" にそろえる。時刻でなければ null
export function parseTime(text: string): string | null {
  const match = /^(\d{1,2}):?(\d{2})$/.exec(text.normalize("NFKC").trim());
  if (match === null || Number(match[1]) > 23 || Number(match[2]) > 59) return null;
  return `${match[1].padStart(2, "0")}:${match[2]}`;
}

function valid(value: unknown): value is Alarm {
  const a = value as Alarm | null;
  return typeof a === "object" && a !== null && typeof a.time === "string" && parseTime(a.time) === a.time
    && Array.isArray(a.days) && a.days.every((day: unknown): boolean => Number.isInteger(day) && (day as number) >= 0 && (day as number) <= 6)
    && typeof a.name === "string" && typeof a.on === "boolean";
}

export function load(): Alarm[] {
  try {
    const list: unknown = JSON.parse(kingy.readFile(FILE) ?? "[]");
    return Array.isArray(list) ? list.filter(valid) : [];
  } catch {
    return [];
  }
}

export function save(alarms: Alarm[]): boolean {
  kingy.createDir("appdata");
  kingy.createDir(DIR);
  return kingy.writeFile(FILE, JSON.stringify(alarms));
}

// after より後で、次に鳴る時刻（ms）
export function next(alarm: Alarm, after: number): number {
  const [hour, minute] = alarm.time.split(":").map(Number);
  const from = new Date(after);
  for (let day = 0; day <= 7; day++) {
    const at = new Date(from.getFullYear(), from.getMonth(), from.getDate() + day, hour, minute);
    if (at.getTime() > after && (alarm.days.length === 0 || alarm.days.includes(at.getDay()))) return at.getTime();
  }
  return Infinity;
}
