// Ed25519（RFC 8032）の署名の検証。秘密の値は扱わないので、時間を一定にする工夫はしない
const P = 2n ** 255n - 19n;
const L = 2n ** 252n + 27742317777372353535851937790883648493n; // 基点の位数

const mod = (a: bigint, m = P): bigint => {
  const r = a % m;
  return r < 0n ? r + m : r;
};

function power(base: bigint, exponent: bigint): bigint {
  let result = 1n;
  for (let b = base, e = exponent; e > 0n; e >>= 1n) {
    if (e & 1n) result = mod(result * b);
    b = mod(b * b);
  }
  return result;
}

const D = mod(-121665n * power(121666n, P - 2n));
const SQRT_M1 = power(2n, (P - 1n) / 4n);

type Point = { x: bigint; y: bigint; z: bigint; t: bigint }; // x/z, y/z, t = xy/z
const point = (x: bigint, y: bigint): Point => ({ x, y, z: 1n, t: mod(x * y) });
const ZERO = point(0n, 1n);

function add(p: Point, q: Point): Point {
  const a = mod((p.y - p.x) * (q.y - q.x));
  const b = mod((p.y + p.x) * (q.y + q.x));
  const c = mod(2n * D * mod(p.t * q.t));
  const d = mod(2n * p.z * q.z);
  const [e, f, g, h] = [b - a, d - c, d + c, b + a];
  return { x: mod(e * f), y: mod(g * h), z: mod(f * g), t: mod(e * h) };
}

function number(bytes: Uint8Array): bigint {
  return Array.from(bytes).reduceRight((n, byte) => n << 8n | BigInt(byte), 0n);
}

// 32 バイトから点に戻す。曲線の上になければ null
function decode(bytes: Uint8Array): Point | null {
  const n = number(bytes);
  const y = n & (1n << 255n) - 1n;
  if (y >= P) return null;
  const u = mod(y * y - 1n);
  const v = mod(D * y * y + 1n);
  let x = mod(u * power(v, 3n) * power(mod(u * power(v, 7n)), (P - 5n) / 8n));
  if (mod(v * x * x) !== u) x = mod(x * SQRT_M1);
  if (mod(v * x * x) !== u) return null;
  const sign = n >> 255n;
  if (x === 0n && sign === 1n) return null;
  return point((x & 1n) === sign ? x : P - x, y);
}

function encode(p: Point): bigint {
  const inverse = power(p.z, P - 2n);
  return mod(p.y * inverse) | (mod(p.x * inverse) & 1n) << 255n;
}

const BASE = decode(Uint8Array.from({ length: 32 }, (_, i) => (i === 0 ? 0x58 : 0x66))) as Point;

export async function verify(key: Uint8Array, message: Uint8Array, signature: Uint8Array): Promise<boolean> {
  if (key.length !== 32 || signature.length !== 64) return false;
  const a = decode(key);
  const s = number(signature.subarray(32));
  if (a === null || s >= L) return false;
  const r = signature.subarray(0, 32);
  const hashed = new Uint8Array(64 + message.length);
  hashed.set(r);
  hashed.set(key, 32);
  hashed.set(message, 64);
  const k = mod(number(new Uint8Array(await crypto.subtle.digest("SHA-512", hashed))), L);
  // R = sB - kA になるか
  const minus: Point = { ...a, x: mod(-a.x), t: mod(-a.t) };
  const both = add(BASE, minus);
  let sum = ZERO;
  for (let bit = 252n; bit >= 0n; bit--) {
    sum = add(sum, sum);
    const [useBase, useKey] = [s >> bit & 1n, k >> bit & 1n];
    if (useBase || useKey) sum = add(sum, useBase && useKey ? both : useBase ? BASE : minus);
  }
  return encode(sum) === number(r);
}
