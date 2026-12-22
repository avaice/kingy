// 誤差の出ない分数。d は正で、n と d は約分済み
export interface Num { n: bigint; d: bigint }

export type Failure = "zero" | "overflow";
export class CalcError extends Error {
  failure: Failure;
  constructor(failure: Failure) {
    super(failure);
    this.failure = failure;
  }
}

export const DIGITS = 16; // 入力と表示の桁数
const LIMIT = 10n ** 100n; // 扱う数の上限
const DEN_LIMIT = 10n ** 120n; // 分母がこれを超えたら KEEP 桁に丸める
const KEEP = 100;

const abs = (v: bigint): bigint => (v < 0n ? -v : v);
const length = (v: bigint): number => v.toString().length;

function reduce(n: bigint, d: bigint): Num {
  if (d < 0n) [n, d] = [-n, -d];
  let [a, b] = [abs(n), d];
  while (b !== 0n) [a, b] = [b, a % b];
  return { n: n / a, d: d / a };
}

function make(n: bigint, d: bigint): Num {
  const v = reduce(n, d);
  if (abs(v.n) >= LIMIT * v.d) throw new CalcError("overflow");
  if (v.d < DEN_LIMIT) return v;
  if (abs(v.n) * LIMIT < v.d) return { n: 0n, d: 1n };
  const scale = 10n ** BigInt(Math.max(0, length(v.d) - length(abs(v.n)) + KEEP));
  return reduce((v.n * scale) / v.d, scale);
}

export const add = (a: Num, b: Num): Num => make(a.n * b.d + b.n * a.d, a.d * b.d);
export const mul = (a: Num, b: Num): Num => make(a.n * b.n, a.d * b.d);
export const negate = (a: Num): Num => ({ n: -a.n, d: a.d });
export function div(a: Num, b: Num): Num {
  if (b.n === 0n) throw new CalcError("zero");
  return make(a.n * b.d, a.d * b.n);
}

// "-12.50" のような入力を読む
export function parse(text: string): Num {
  const [whole, fraction = ""] = text.split(".");
  return make(BigInt(whole + fraction), 10n ** BigInt(fraction.length));
}

// 整数部を 3 桁ごとに区切る
export function group(text: string): string {
  const [whole, fraction] = text.split(".");
  const grouped = whole.replace(/\B(?=(\d{3})+$)/g, ",");
  return fraction === undefined ? grouped : `${grouped}.${fraction}`;
}

// DIGITS 桁に四捨五入した表示
export function format(v: Num): string {
  if (v.n === 0n) return "0";
  const sign = v.n < 0n ? "-" : "";
  const n = abs(v.n);
  const digitsAt = (exponent: number): bigint => {
    const shift = DIGITS - 1 - exponent;
    const [a, b] = shift >= 0 ? [n * 10n ** BigInt(shift), v.d] : [n, v.d * 10n ** BigInt(-shift)];
    return (a * 2n + b) / (b * 2n);
  };
  // 先頭の桁の位。桁数の差か、その 1 つ下になる
  let exponent = length(n) - length(v.d);
  if (length(digitsAt(exponent)) < DIGITS) exponent--;
  let digits = digitsAt(exponent).toString();
  if (digits.length > DIGITS) exponent++; // 四捨五入で桁が上がった
  digits = digits.replace(/0+$/, "");
  if (exponent >= DIGITS || exponent < -6) {
    const rest = digits.slice(1);
    return `${sign}${digits[0]}${rest ? `.${rest}` : ""}e${exponent < 0 ? "-" : "+"}${Math.abs(exponent)}`;
  }
  if (exponent < 0) return `${sign}0.${"0".repeat(-exponent - 1)}${digits}`;
  const whole = digits.slice(0, exponent + 1).padEnd(exponent + 1, "0");
  const fraction = digits.slice(exponent + 1);
  return group(sign + whole + (fraction ? `.${fraction}` : ""));
}
