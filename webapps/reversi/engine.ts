// リバーシ（オセロ）のエンジン
// 64 マスを 32 bit の組 (lo, hi) で持ち、探索中にオブジェクトを作らないようにする。
// 0 = a1 ... 7 = h1, 56 = a8 ... 63 = h8。d4=27(白), e4=28(黒), d5=35(黒), e5=36(白)

export const BLACK = 1;
export const WHITE = -1;
export const EMPTY = 0;

export type Color = typeof BLACK | typeof WHITE;

export interface SearchResult {
  move: number; // 0..63, パスなら -1
  score: number; // 手番から見た評価値（終盤完全読みは石差）
  depth: number; // 到達した深さ（完全読みなら残り空き数）
  exact: boolean; // 完全読みなら true
  wdl: boolean; // 勝敗のみの完全読みなら true
  nodes: number;
  fromBook: boolean;
}

export interface BoardState {
  blackLo: number;
  blackHi: number;
  whiteLo: number;
  whiteHi: number;
  turn: Color;
}

export interface LevelConfig {
  id: number;
  midDepth: number;
  wdlDepth: number;
  exactDepth: number;
  timeMs: number;
  book: number; // 0: なし, 1: 浅め, 2: フル
  randomness: number; // 揺らぎ（評価値）
}

export const LEVELS: readonly LevelConfig[] = [
  { id: 1, midDepth: 2, wdlDepth: 0, exactDepth: 0, timeMs: 120, book: 0, randomness: 420 },
  { id: 2, midDepth: 4, wdlDepth: 0, exactDepth: 6, timeMs: 250, book: 1, randomness: 140 },
  { id: 3, midDepth: 7, wdlDepth: 12, exactDepth: 9, timeMs: 650, book: 2, randomness: 25 },
  { id: 4, midDepth: 12, wdlDepth: 14, exactDepth: 11, timeMs: 1600, book: 2, randomness: 0 },
];

// ---- 盤面ユーティリティ ----

export function initialState(): BoardState {
  // d4(27)=W, e4(28)=B, d5(35)=B(hi:3), e5(36)=W(hi:4)
  return {
    blackLo: (1 << 28) >>> 0,
    blackHi: (1 << 3) >>> 0,
    whiteLo: (1 << 27) >>> 0,
    whiteHi: (1 << 4) >>> 0,
    turn: BLACK,
  };
}

export function sqName(sq: number): string {
  if (sq < 0 || sq >= 64) return "--";
  return String.fromCharCode(65 + (sq & 7)) + String(1 + (sq >>> 3));
}

export function parseSq(s: string): number {
  const c = s.charCodeAt(0) | 32;
  const r = s.charCodeAt(1) - 49;
  const col = c - 97;
  if (col < 0 || col > 7 || r < 0 || r > 7) return -1;
  return (r << 3) | col;
}

export function popcnt32(x: number): number {
  x = x - ((x >>> 1) & 0x55555555);
  x = (x & 0x33333333) + ((x >>> 2) & 0x33333333);
  x = (x + (x >>> 4)) & 0x0f0f0f0f;
  return Math.imul(x, 0x01010101) >>> 24;
}

export function ctz32(x: number): number {
  return 31 - Math.clz32(x & -x);
}

// 合法手・反転結果の共有レジスタ（アロケーション回避）
let _mvLo = 0;
let _mvHi = 0;
let _flLo = 0;
let _flHi = 0;

// Kogge-Stone による全 8 方向一括合法手生成
function genMoves(pLo: number, pHi: number, oLo: number, oHi: number): void {
  const eLo = ~(pLo | oLo);
  const eHi = ~(pHi | oHi);
  let mvLo = 0;
  let mvHi = 0;
  let moLo: number, moHi: number, tLo: number, tHi: number;

  // East (+1)
  moLo = oLo & 0xfefefefe;
  moHi = oHi & 0xfefefefe;
  tLo = moLo & (pLo << 1);
  tHi = moHi & (pHi << 1);
  tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
  tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
  tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
  tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
  tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
  mvLo |= eLo & ((tLo << 1) & 0xfefefefe);
  mvHi |= eHi & ((tHi << 1) & 0xfefefefe);

  // West (-1)
  moLo = oLo & 0x7f7f7f7f;
  moHi = oHi & 0x7f7f7f7f;
  tLo = moLo & (pLo >>> 1);
  tHi = moHi & (pHi >>> 1);
  tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
  tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
  tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
  tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
  tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
  mvLo |= eLo & ((tLo >>> 1) & 0x7f7f7f7f);
  mvHi |= eHi & ((tHi >>> 1) & 0x7f7f7f7f);

  // South (+8)
  tLo = oLo & (pLo << 8);
  tHi = oHi & ((pHi << 8) | (pLo >>> 24));
  tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
  tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
  tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
  tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
  tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
  mvLo |= eLo & (tLo << 8);
  mvHi |= eHi & ((tHi << 8) | (tLo >>> 24));

  // North (-8)
  tLo = oLo & ((pLo >>> 8) | (pHi << 24));
  tHi = oHi & (pHi >>> 8);
  tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
  tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
  tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
  tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
  tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
  mvLo |= eLo & ((tLo >>> 8) | (tHi << 24));
  mvHi |= eHi & (tHi >>> 8);

  // Diagonal horizontal mask
  const mdLo = oLo & 0x7e7e7e7e;
  const mdHi = oHi & 0x7e7e7e7e;

  // South-East (+9)
  tLo = mdLo & (pLo << 9);
  tHi = mdHi & ((pHi << 9) | (pLo >>> 23));
  tHi |= mdHi & ((tHi << 9) | (tLo >>> 23)); tLo |= mdLo & (tLo << 9);
  tHi |= mdHi & ((tHi << 9) | (tLo >>> 23)); tLo |= mdLo & (tLo << 9);
  tHi |= mdHi & ((tHi << 9) | (tLo >>> 23)); tLo |= mdLo & (tLo << 9);
  tHi |= mdHi & ((tHi << 9) | (tLo >>> 23)); tLo |= mdLo & (tLo << 9);
  tHi |= mdHi & ((tHi << 9) | (tLo >>> 23)); tLo |= mdLo & (tLo << 9);
  mvLo |= eLo & (tLo << 9);
  mvHi |= eHi & ((tHi << 9) | (tLo >>> 23));

  // North-West (-9)
  tLo = mdLo & ((pLo >>> 9) | (pHi << 23));
  tHi = mdHi & (pHi >>> 9);
  tLo |= mdLo & ((tLo >>> 9) | (tHi << 23)); tHi |= mdHi & (tHi >>> 9);
  tLo |= mdLo & ((tLo >>> 9) | (tHi << 23)); tHi |= mdHi & (tHi >>> 9);
  tLo |= mdLo & ((tLo >>> 9) | (tHi << 23)); tHi |= mdHi & (tHi >>> 9);
  tLo |= mdLo & ((tLo >>> 9) | (tHi << 23)); tHi |= mdHi & (tHi >>> 9);
  tLo |= mdLo & ((tLo >>> 9) | (tHi << 23)); tHi |= mdHi & (tHi >>> 9);
  mvLo |= eLo & ((tLo >>> 9) | (tHi << 23));
  mvHi |= eHi & (tHi >>> 9);

  // South-West (+7)
  tLo = mdLo & (pLo << 7);
  tHi = mdHi & ((pHi << 7) | (pLo >>> 25));
  tHi |= mdHi & ((tHi << 7) | (tLo >>> 25)); tLo |= mdLo & (tLo << 7);
  tHi |= mdHi & ((tHi << 7) | (tLo >>> 25)); tLo |= mdLo & (tLo << 7);
  tHi |= mdHi & ((tHi << 7) | (tLo >>> 25)); tLo |= mdLo & (tLo << 7);
  tHi |= mdHi & ((tHi << 7) | (tLo >>> 25)); tLo |= mdLo & (tLo << 7);
  tHi |= mdHi & ((tHi << 7) | (tLo >>> 25)); tLo |= mdLo & (tLo << 7);
  mvLo |= eLo & (tLo << 7);
  mvHi |= eHi & ((tHi << 7) | (tLo >>> 25));

  // North-East (-7)
  tLo = mdLo & ((pLo >>> 7) | (pHi << 25));
  tHi = mdHi & (pHi >>> 7);
  tLo |= mdLo & ((tLo >>> 7) | (tHi << 25)); tHi |= mdHi & (tHi >>> 7);
  tLo |= mdLo & ((tLo >>> 7) | (tHi << 25)); tHi |= mdHi & (tHi >>> 7);
  tLo |= mdLo & ((tLo >>> 7) | (tHi << 25)); tHi |= mdHi & (tHi >>> 7);
  tLo |= mdLo & ((tLo >>> 7) | (tHi << 25)); tHi |= mdHi & (tHi >>> 7);
  tLo |= mdLo & ((tLo >>> 7) | (tHi << 25)); tHi |= mdHi & (tHi >>> 7);
  mvLo |= eLo & ((tLo >>> 7) | (tHi << 25));
  mvHi |= eHi & (tHi >>> 7);

  _mvLo = mvLo >>> 0;
  _mvHi = mvHi >>> 0;
}

// 1 手 sq (0..63) に対する反転石ビットを _flLo, _flHi に計算
function computeFlips(sq: number, pLo: number, pHi: number, oLo: number, oHi: number): void {
  const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
  const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
  let fLo = 0;
  let fHi = 0;
  let tLo: number, tHi: number, nLo: number, nHi: number;
  const moLo = oLo & 0x7e7e7e7e;
  const moHi = oHi & 0x7e7e7e7e;

  // East (+1)
  tLo = moLo & ((mLo << 1) & 0xfefefefe);
  tHi = moHi & ((mHi << 1) & 0xfefefefe);
  if ((tLo | tHi) !== 0) {
    tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
    tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
    tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
    tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
    tLo |= moLo & (tLo << 1); tHi |= moHi & (tHi << 1);
    if ((((tLo << 1) & 0xfefefefe) & pLo | ((tHi << 1) & 0xfefefefe) & pHi) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // West (-1)
  tLo = moLo & ((mLo >>> 1) & 0x7f7f7f7f);
  tHi = moHi & ((mHi >>> 1) & 0x7f7f7f7f);
  if ((tLo | tHi) !== 0) {
    tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
    tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
    tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
    tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
    tLo |= moLo & (tLo >>> 1); tHi |= moHi & (tHi >>> 1);
    if ((((tLo >>> 1) & 0x7f7f7f7f) & pLo | ((tHi >>> 1) & 0x7f7f7f7f) & pHi) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // South (+8)
  tLo = oLo & (mLo << 8);
  tHi = oHi & ((mHi << 8) | (mLo >>> 24));
  if ((tLo | tHi) !== 0) {
    tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
    tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
    tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
    tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
    tHi |= oHi & ((tHi << 8) | (tLo >>> 24)); tLo |= oLo & (tLo << 8);
    nLo = tLo << 8;
    nHi = (tHi << 8) | (tLo >>> 24);
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // North (-8)
  tLo = oLo & ((mLo >>> 8) | (mHi << 24));
  tHi = oHi & (mHi >>> 8);
  if ((tLo | tHi) !== 0) {
    tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
    tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
    tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
    tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
    tLo |= oLo & ((tLo >>> 8) | (tHi << 24)); tHi |= oHi & (tHi >>> 8);
    nLo = (tLo >>> 8) | (tHi << 24);
    nHi = tHi >>> 8;
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // South-East (+9)
  tLo = moLo & ((mLo << 9) & 0xfefefefe);
  tHi = moHi & (((mHi << 9) | (mLo >>> 23)) & 0xfefefefe);
  if ((tLo | tHi) !== 0) {
    tHi |= moHi & ((tHi << 9) | (tLo >>> 23)); tLo |= moLo & (tLo << 9);
    tHi |= moHi & ((tHi << 9) | (tLo >>> 23)); tLo |= moLo & (tLo << 9);
    tHi |= moHi & ((tHi << 9) | (tLo >>> 23)); tLo |= moLo & (tLo << 9);
    tHi |= moHi & ((tHi << 9) | (tLo >>> 23)); tLo |= moLo & (tLo << 9);
    tHi |= moHi & ((tHi << 9) | (tLo >>> 23)); tLo |= moLo & (tLo << 9);
    nLo = (tLo << 9) & 0xfefefefe;
    nHi = ((tHi << 9) | (tLo >>> 23)) & 0xfefefefe;
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // North-West (-9)
  tLo = moLo & (((mLo >>> 9) | (mHi << 23)) & 0x7f7f7f7f);
  tHi = moHi & ((mHi >>> 9) & 0x7f7f7f7f);
  if ((tLo | tHi) !== 0) {
    tLo |= moLo & ((tLo >>> 9) | (tHi << 23)); tHi |= moHi & (tHi >>> 9);
    tLo |= moLo & ((tLo >>> 9) | (tHi << 23)); tHi |= moHi & (tHi >>> 9);
    tLo |= moLo & ((tLo >>> 9) | (tHi << 23)); tHi |= moHi & (tHi >>> 9);
    tLo |= moLo & ((tLo >>> 9) | (tHi << 23)); tHi |= moHi & (tHi >>> 9);
    tLo |= moLo & ((tLo >>> 9) | (tHi << 23)); tHi |= moHi & (tHi >>> 9);
    nLo = ((tLo >>> 9) | (tHi << 23)) & 0x7f7f7f7f;
    nHi = (tHi >>> 9) & 0x7f7f7f7f;
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // South-West (+7)
  tLo = moLo & ((mLo << 7) & 0x7f7f7f7f);
  tHi = moHi & (((mHi << 7) | (mLo >>> 25)) & 0x7f7f7f7f);
  if ((tLo | tHi) !== 0) {
    tHi |= moHi & ((tHi << 7) | (tLo >>> 25)); tLo |= moLo & (tLo << 7);
    tHi |= moHi & ((tHi << 7) | (tLo >>> 25)); tLo |= moLo & (tLo << 7);
    tHi |= moHi & ((tHi << 7) | (tLo >>> 25)); tLo |= moLo & (tLo << 7);
    tHi |= moHi & ((tHi << 7) | (tLo >>> 25)); tLo |= moLo & (tLo << 7);
    tHi |= moHi & ((tHi << 7) | (tLo >>> 25)); tLo |= moLo & (tLo << 7);
    nLo = (tLo << 7) & 0x7f7f7f7f;
    nHi = ((tHi << 7) | (tLo >>> 25)) & 0x7f7f7f7f;
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  // North-East (-7)
  tLo = moLo & (((mLo >>> 7) | (mHi << 25)) & 0xfefefefe);
  tHi = moHi & ((mHi >>> 7) & 0xfefefefe);
  if ((tLo | tHi) !== 0) {
    tLo |= moLo & ((tLo >>> 7) | (tHi << 25)); tHi |= moHi & (tHi >>> 7);
    tLo |= moLo & ((tLo >>> 7) | (tHi << 25)); tHi |= moHi & (tHi >>> 7);
    tLo |= moLo & ((tLo >>> 7) | (tHi << 25)); tHi |= moHi & (tHi >>> 7);
    tLo |= moLo & ((tLo >>> 7) | (tHi << 25)); tHi |= moHi & (tHi >>> 7);
    tLo |= moLo & ((tLo >>> 7) | (tHi << 25)); tHi |= moHi & (tHi >>> 7);
    nLo = ((tLo >>> 7) | (tHi << 25)) & 0xfefefefe;
    nHi = (tHi >>> 7) & 0xfefefefe;
    if (((nLo & pLo) | (nHi & pHi)) !== 0) {
      fLo |= tLo; fHi |= tHi;
    }
  }

  _flLo = fLo >>> 0;
  _flHi = fHi >>> 0;
}

// ---- 公開ボード操作 ----

export function getBitboards(s: BoardState): [number, number, number, number] {
  return s.turn === BLACK
    ? [s.blackLo, s.blackHi, s.whiteLo, s.whiteHi]
    : [s.whiteLo, s.whiteHi, s.blackLo, s.blackHi];
}

export function legalMovesMask(s: BoardState): [number, number] {
  const [pLo, pHi, oLo, oHi] = getBitboards(s);
  genMoves(pLo, pHi, oLo, oHi);
  return [_mvLo, _mvHi];
}

export function legalMovesList(s: BoardState): number[] {
  const [pLo, pHi, oLo, oHi] = getBitboards(s);
  genMoves(pLo, pHi, oLo, oHi);
  const list: number[] = [];
  let m = _mvLo;
  while (m !== 0) {
    const bit = m & -m;
    list.push(31 - Math.clz32(bit));
    m ^= bit;
  }
  m = _mvHi;
  while (m !== 0) {
    const bit = m & -m;
    list.push(32 + 31 - Math.clz32(bit));
    m ^= bit;
  }
  return list;
}

export function applyMove(s: BoardState, sq: number): { state: BoardState; flipped: number[]; passed: boolean } | null {
  const [pLo, pHi, oLo, oHi] = getBitboards(s);
  if (sq < 0 || sq >= 64) return null;
  if (((pLo | oLo) & (sq < 32 ? (1 << sq) : 0)) !== 0 || ((pHi | oHi) & (sq >= 32 ? (1 << (sq - 32)) : 0)) !== 0) {
    return null;
  }
  computeFlips(sq, pLo, pHi, oLo, oHi);
  const fLo = _flLo;
  const fHi = _flHi;
  if ((fLo | fHi) === 0) return null;

  const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
  const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
  const npLo = (pLo | mLo | fLo) >>> 0;
  const npHi = (pHi | mHi | fHi) >>> 0;
  const noLo = (oLo & ~fLo) >>> 0;
  const noHi = (oHi & ~fHi) >>> 0;

  const flipped: number[] = [];
  let t = fLo;
  while (t !== 0) {
    const b = t & -t;
    flipped.push(31 - Math.clz32(b));
    t ^= b;
  }
  t = fHi;
  while (t !== 0) {
    const b = t & -t;
    flipped.push(32 + 31 - Math.clz32(b));
    t ^= b;
  }

  const nextTurn: Color = (s.turn === BLACK ? WHITE : BLACK);
  const state: BoardState = s.turn === BLACK
    ? { blackLo: npLo, blackHi: npHi, whiteLo: noLo, whiteHi: noHi, turn: nextTurn }
    : { blackLo: noLo, blackHi: noHi, whiteLo: npLo, whiteHi: npHi, turn: nextTurn };

  return { state, flipped, passed: false };
}

export function countDiscs(s: BoardState): { black: number; white: number; empty: number } {
  const black = popcnt32(s.blackLo) + popcnt32(s.blackHi);
  const white = popcnt32(s.whiteLo) + popcnt32(s.whiteHi);
  return { black, white, empty: 64 - black - white };
}

export function discAt(s: BoardState, sq: number): number {
  if (sq < 32) {
    const m = 1 << sq;
    if ((s.blackLo & m) !== 0) return BLACK;
    if ((s.whiteLo & m) !== 0) return WHITE;
    return EMPTY;
  } else {
    const m = 1 << (sq - 32);
    if ((s.blackHi & m) !== 0) return BLACK;
    if ((s.whiteHi & m) !== 0) return WHITE;
    return EMPTY;
  }
}

export function isGameOver(s: BoardState): boolean {
  genMoves(s.blackLo, s.blackHi, s.whiteLo, s.whiteHi);
  if ((_mvLo | _mvHi) !== 0) return false;
  genMoves(s.whiteLo, s.whiteHi, s.blackLo, s.blackHi);
  return (_mvLo | _mvHi) === 0;
}

export function nextTurnState(s: BoardState): { state: BoardState; passed: boolean; over: boolean } {
  const [pLo, pHi, oLo, oHi] = getBitboards(s);
  genMoves(pLo, pHi, oLo, oHi);
  if ((_mvLo | _mvHi) !== 0) return { state: s, passed: false, over: false };
  genMoves(oLo, oHi, pLo, pHi);
  if ((_mvLo | _mvHi) !== 0) {
    const flippedTurn: Color = s.turn === BLACK ? WHITE : BLACK;
    return { state: { ...s, turn: flippedTurn }, passed: true, over: false };
  }
  return { state: s, passed: false, over: true };
}

// ---- Zobrist ハッシュ（64 bit = 2 x 32 bit） ----

const Z_P_LO = new Uint32Array(64);
const Z_P_HI = new Uint32Array(64);
const Z_O_LO = new Uint32Array(64);
const Z_O_HI = new Uint32Array(64);

(function initZobrist() {
  let seed = 0x9e3779b9;
  const next = (): number => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return seed >>> 0;
  };
  for (let i = 0; i < 64; i++) {
    Z_P_LO[i] = next();
    Z_P_HI[i] = next();
    // 自分と相手を入れ替えた盤のハッシュは、上下の 32 bit を入れ替えた値になる
    Z_O_LO[i] = Z_P_HI[i];
    Z_O_HI[i] = Z_P_LO[i];
  }
})();

function computeHash(pLo: number, pHi: number, oLo: number, oHi: number): [number, number] {
  let hLo = 0;
  let hHi = 0;
  let t = pLo;
  while (t !== 0) { const b = t & -t; const i = 31 - Math.clz32(b); hLo ^= Z_P_LO[i]; hHi ^= Z_P_HI[i]; t ^= b; }
  t = pHi;
  while (t !== 0) { const b = t & -t; const i = 32 + 31 - Math.clz32(b); hLo ^= Z_P_LO[i]; hHi ^= Z_P_HI[i]; t ^= b; }
  t = oLo;
  while (t !== 0) { const b = t & -t; const i = 31 - Math.clz32(b); hLo ^= Z_O_LO[i]; hHi ^= Z_O_HI[i]; t ^= b; }
  t = oHi;
  while (t !== 0) { const b = t & -t; const i = 32 + 31 - Math.clz32(b); hLo ^= Z_O_LO[i]; hHi ^= Z_O_HI[i]; t ^= b; }
  return [hLo >>> 0, hHi >>> 0];
}

// ---- 置換表（TT: フラットな型付き配列、131072 エントリ） ----

const TT_BITS = 17;
const TT_SIZE = 1 << TT_BITS;
const TT_MASK = TT_SIZE - 1;
const TT_NONE = 0;
const TT_EXACT = 1;
const TT_LOWER = 2;
const TT_UPPER = 3;
const TT_END_BIT = 4; // 終盤完全読みエントリの識別ビット（中盤評価値との混同を防ぐ）

const ttKeyLo = new Uint32Array(TT_SIZE);
const ttKeyHi = new Uint32Array(TT_SIZE);
const ttScore = new Int16Array(TT_SIZE);
const ttDepth = new Int8Array(TT_SIZE);
const ttFlag = new Uint8Array(TT_SIZE);
const ttMove = new Int8Array(TT_SIZE);
const ttGen = new Uint8Array(TT_SIZE);
let currentGen = 1;

export function clearTT(): void {
  ttFlag.fill(TT_NONE);
  currentGen = 1;
}

function ttStore(hLo: number, hHi: number, depth: number, flag: number, score: number, move: number): void {
  hLo >>>= 0;
  hHi >>>= 0;
  const idx = hLo & TT_MASK;
  const oldFlag = ttFlag[idx];
  const isEnd = (flag & TT_END_BIT) !== 0;
  const oldIsEnd = (oldFlag & TT_END_BIT) !== 0;
  // 終盤完全読み結果を中盤評価値で上書きしにくくし、深さ優先 + 世代更新
  if (
    oldFlag === TT_NONE ||
    ttGen[idx] !== currentGen ||
    (isEnd && !oldIsEnd) ||
    (ttKeyLo[idx] === hLo && ttKeyHi[idx] === hHi && isEnd === oldIsEnd && depth >= ttDepth[idx]) ||
    (isEnd === oldIsEnd && depth >= ttDepth[idx] - 1)
  ) {
    ttKeyLo[idx] = hLo;
    ttKeyHi[idx] = hHi;
    ttDepth[idx] = depth;
    ttFlag[idx] = flag;
    ttScore[idx] = score;
    ttMove[idx] = move;
    ttGen[idx] = currentGen;
  }
}

// ---- 静的評価関数（パターンテーブル + 確定石 + 着手可能数 + 開放度 + 偶奇） ----

// 8bit -> base-3 (bit i -> 3^i)
const BIT_TO_B3 = new Int16Array(256);
// 6561 = 3^8: 0=empty, 1=my, 2=op
const EDGE_EARLY = new Int16Array(6561);
const EDGE_MID = new Int16Array(6561);
const EDGE_LATE = new Int16Array(6561);
const ROW2_MID = new Int16Array(6561);
const ROW3_MID = new Int16Array(6561);
const ROW4_MID = new Int16Array(6561);
const DIAG8_MID = new Int16Array(6561);

// マスの静的重み（手順並替え・終盤補助用）
const SQ_ORDER_WEIGHT = new Int16Array([
  1000, -180,  110,   40,   40,  110, -180, 1000,
  -180, -320,  -20,   -5,   -5,  -20, -320, -180,
   110,  -20,   35,    5,    5,   35,  -20,  110,
    40,   -5,    5,    2,    2,    5,   -5,   40,
    40,   -5,    5,    2,    2,    5,   -5,   40,
   110,  -20,   35,    5,    5,   35,  -20,  110,
  -180, -320,  -20,   -5,   -5,  -20, -320, -180,
  1000, -180,  110,   40,   40,  110, -180, 1000,
]);

// 4 象限の偶奇マスク
const QUAD_TL_LO = 0x0f0f0f0f;
const QUAD_TR_LO = 0xf0f0f0f0;
const QUAD_BL_HI = 0x0f0f0f0f;
const QUAD_BR_HI = 0xf0f0f0f0;

// 端と角の補助定数
const CORNER_MASK_LO = 0x00000081;
const CORNER_MASK_HI = 0x81000000;

function extractCol(lo: number, hi: number, c: number): number {
  const sLo = lo >>> c;
  const sHi = hi >>> c;
  return (
    (sLo & 1) |
    ((sLo >>> 7) & 2) |
    ((sLo >>> 14) & 4) |
    ((sLo >>> 21) & 8) |
    ((sHi << 4) & 16) |
    ((sHi >>> 3) & 32) |
    ((sHi >>> 10) & 64) |
    ((sHi >>> 17) & 128)
  );
}

function extractDiagA1H8(lo: number, hi: number): number {
  return (
    (lo & 1) |
    ((lo >>> 8) & 2) |
    ((lo >>> 16) & 4) |
    ((lo >>> 24) & 8) |
    (hi & 16) |
    ((hi >>> 8) & 32) |
    ((hi >>> 16) & 64) |
    ((hi >>> 24) & 128)
  );
}

function extractDiagH1A8(lo: number, hi: number): number {
  return (
    ((lo >>> 7) & 1) |
    ((lo >>> 13) & 2) |
    ((lo >>> 19) & 4) |
    ((lo >>> 25) & 8) |
    ((hi << 1) & 16) |
    ((hi >>> 5) & 32) |
    ((hi >>> 11) & 64) |
    ((hi >>> 17) & 128)
  );
}

// 1 本のラインの確定石（端から同色が途切れず並ぶ石、または全埋めライン）を数える
function edgeStableCount(line: Int8Array, color: number): number {
  let full = true;
  for (let i = 0; i < 8; i++) if (line[i] === 0) { full = false; break; }
  if (full) {
    let cnt = 0;
    for (let i = 0; i < 8; i++) if (line[i] === color) cnt++;
    return cnt;
  }
  let cnt = 0;
  for (let i = 0; i < 8 && line[i] === color; i++) cnt++;
  if (cnt === 8) return 8;
  for (let i = 7; i >= 0 && line[i] === color; i--) cnt++;
  return cnt;
}

// 1 次元 8 マス辺の高度なパターン評価（対称性を保ち、片側から見たスコア）
function scoreEdgeLine(cells: Int8Array, color: number, stage: number): number {
  const c0 = cells[0] === color ? 1 : cells[0] === 0 ? 0 : -1;
  const c1 = cells[1] === color ? 1 : cells[1] === 0 ? 0 : -1;
  const c2 = cells[2] === color ? 1 : cells[2] === 0 ? 0 : -1;
  const c3 = cells[3] === color ? 1 : cells[3] === 0 ? 0 : -1;
  const c4 = cells[4] === color ? 1 : cells[4] === 0 ? 0 : -1;
  const c5 = cells[5] === color ? 1 : cells[5] === 0 ? 0 : -1;
  const c6 = cells[6] === color ? 1 : cells[6] === 0 ? 0 : -1;
  const c7 = cells[7] === color ? 1 : cells[7] === 0 ? 0 : -1;
  const arr = [c0, c1, c2, c3, c4, c5, c6, c7];

  let score = 0;
  const cornerW = stage === 0 ? 480 : stage === 1 ? 460 : 420;
  const stableW = stage === 0 ? 60 : stage === 1 ? 85 : 120;

  // 角の所有
  if (c0 === 1) score += cornerW;
  else if (c0 === -1) score -= cornerW;
  if (c7 === 1) score += cornerW;
  else if (c7 === -1) score -= cornerW;

  // 辺の確定石（角からの連続・満杯の辺）
  const myStable = edgeStableCount(cells, color);
  const opStable = edgeStableCount(cells, -color);
  score += (myStable - opStable) * stableW;

  // 辺の形パターン（左端と右端の両向きで調べる）
  for (let side = 0; side < 2; side++) {
    const a0 = side === 0 ? c0 : c7; // 角
    const a1 = side === 0 ? c1 : c6; // C
    const a2 = side === 0 ? c2 : c5; // A
    const a3 = side === 0 ? c3 : c4; // B
    const a4 = side === 0 ? c4 : c3; // B'
    const a5 = side === 0 ? c5 : c2; // A'
    const a6 = side === 0 ? c6 : c1; // C'
    const a7 = side === 0 ? c7 : c0; // 反対角

    if (a0 === 0) {
      // C 打ちの危険度
      if (a1 === 1) {
        if (a2 === 0 && a3 === 0) score -= stage === 2 ? 120 : 195; // 孤立 C
        else if (a2 === -1) {
          // 反対側が塞がっていなければ角を取られやすい
          if (a3 === 1 && a4 === 1 && a5 === 1 && a6 === 0) score -= 240; // 典型的危険形
          else score -= 115;
        } else if (a2 === 1 && a3 === 1 && a4 === 1 && a5 === 1 && a6 === 0) {
          // 5 マスウイング（危険！）
          score -= stage === 2 ? 110 : 185;
        } else if (a2 === 1 && a3 === 1 && a4 === 1 && a5 === 0) {
          // 4 マスウイング（要注意）
          score -= 70;
        } else if (a2 === 1 && a3 === 0) {
          // 2 マス C+A（悪形）
          score -= 100;
        } else {
          score -= 80;
        }
      } else if (a1 === -1) {
        if (a2 === 0 && a3 === 0) score += stage === 2 ? 120 : 195;
        else if (a2 === 1) {
          if (a3 === -1 && a4 === -1 && a5 === -1 && a6 === 0) score += 240;
          else score += 115;
        } else if (a2 === -1 && a3 === -1 && a4 === -1 && a5 === -1 && a6 === 0) {
          score += stage === 2 ? 110 : 185;
        } else if (a2 === -1 && a3 === -1 && a4 === -1 && a5 === 0) {
          score += 70;
        } else if (a2 === -1 && a3 === 0) {
          score += 100;
        } else {
          score += 80;
        }
      }

      // 山・ブロック（両 C が空のときに A-B-B-A が強い）
      if (a1 === 0 && a6 === 0 && a7 === 0) {
        if (a2 === 1 && a3 === 1 && a4 === 1 && a5 === 1) score += 180; // 4連山
        if (a2 === -1 && a3 === -1 && a4 === -1 && a5 === -1) score -= 180;
        if (a2 === 1 && a3 === 1 && a4 === 1 && a5 === 0) score += 55; // 3連
        if (a2 === -1 && a3 === -1 && a4 === -1 && a5 === 0) score -= 55;
      }

      // ウエッジ（相手の両脇に割り込み）
      if (a1 === 0 && a2 === 1 && a3 === -1) score += 25;
      if (a1 === 0 && a2 === -1 && a3 === 1) score -= 25;
    } else if (a0 === 1) {
      // 角を取った後の連なり（安全石をさらに評価）
      let run = 0;
      for (let k = 1; k < 7 && arr[side === 0 ? k : 7 - k] === 1; k++) run++;
      score += run * 22;
    } else {
      let run = 0;
      for (let k = 1; k < 7 && arr[side === 0 ? k : 7 - k] === -1; k++) run++;
      score -= run * 22;
    }
  }

  // 両角空のときの辺の空き数偶奇（偶数辺の方が有利になりやすい）
  if (c0 === 0 && c7 === 0) {
    let empties = 0;
    for (let i = 1; i <= 6; i++) if (arr[i] === 0) empties++;
    if (c1 === 0 && c6 === 0) {
      // A, B のみの辺のバランス
      let myA = (c2 === 1 ? 1 : 0) + (c5 === 1 ? 1 : 0);
      let opA = (c2 === -1 ? 1 : 0) + (c5 === -1 ? 1 : 0);
      score += (myA - opA) * (stage === 0 ? 48 : 34);
    }
    if (empties === 1) {
      // 残り 1 マスは危険（スウィッチ/ウィッジ以外）
      if (c1 === 1 && c6 === 1) score -= 25;
      if (c1 === -1 && c6 === -1) score += 25;
    }
  }

  return score;
}

(function initPatterns() {
  for (let m = 0; m < 256; m++) {
    let v = 0;
    let p = 1;
    for (let i = 0; i < 8; i++) {
      if ((m & (1 << i)) !== 0) v += p;
      p *= 3;
    }
    BIT_TO_B3[m] = v;
  }

  const cells = new Int8Array(8);
  const wRow2 = [ -85, -135, -16, -8, -8, -16, -135, -85 ];
  const wRow3 = [  46,  -15,  14,  2,  2,  14,  -15,  46 ];
  const wRow4 = [  16,   -8,   2,  3,  3,   2,   -8,  16 ];
  const wDiag = [ 120, -140,  18,  4,  4,  18, -140, 120 ];

  for (let idx = 0; idx < 6561; idx++) {
    let t = idx;
    for (let i = 0; i < 8; i++) {
      const d = t % 3;
      t = (t / 3) | 0;
      cells[i] = d === 0 ? 0 : d === 1 ? 1 : -1;
    }

    EDGE_EARLY[idx] = scoreEdgeLine(cells, 1, 0);
    EDGE_MID[idx] = scoreEdgeLine(cells, 1, 1);
    EDGE_LATE[idx] = scoreEdgeLine(cells, 1, 2);

    let r2 = 0, r3 = 0, r4 = 0, dg = 0;
    for (let i = 0; i < 8; i++) {
      const c = cells[i];
      if (c === 0) continue;
      r2 += c * wRow2[i];
      r3 += c * wRow3[i];
      r4 += c * wRow4[i];
      dg += c * wDiag[i];
    }
    // 2 行目の連続壁（中央 4 マスが揃っていると開放度が落ちやすいので少し調整）
    let r2Mid = 0;
    for (let i = 2; i <= 5; i++) r2Mid += cells[i];
    if (r2Mid === 4) r2 += 12;
    else if (r2Mid === -4) r2 -= 12;

    ROW2_MID[idx] = r2;
    ROW3_MID[idx] = r3;
    ROW4_MID[idx] = r4;
    DIAG8_MID[idx] = dg;
  }
})();

// 角と X マス・C マスの精密補正（角が空いているときの X 打ちは強烈に不利）
function cornerXAdjustment(pLo: number, pHi: number, oLo: number, oHi: number, xPenalty: number, cPenalty: number): number {
  let score = 0;
  const occLo = pLo | oLo;
  const occHi = pHi | oHi;

  // a1 (lo bit 0), X=b2 (lo bit 9), C=b1(1), a2(8)
  if ((occLo & 0x00000001) === 0) {
    if ((pLo & 0x00000200) !== 0) score -= xPenalty;
    else if ((oLo & 0x00000200) !== 0) score += xPenalty;
    if ((pLo & 0x00000100) !== 0) score -= cPenalty;
    else if ((oLo & 0x00000100) !== 0) score += cPenalty;
    if ((pLo & 0x00000002) !== 0) score -= cPenalty;
    else if ((oLo & 0x00000002) !== 0) score += cPenalty;
  } else if ((pLo & 0x00000001) !== 0) {
    if ((pLo & 0x00000200) !== 0) score += 160;
    if ((oLo & 0x00000200) !== 0) score -= 40;
  } else {
    if ((oLo & 0x00000200) !== 0) score -= 160;
    if ((pLo & 0x00000200) !== 0) score += 40;
  }

  // h1 (lo bit 7), X=g2 (lo bit 14), C=g1(6), h2(15)
  if ((occLo & 0x00000080) === 0) {
    if ((pLo & 0x00004000) !== 0) score -= xPenalty;
    else if ((oLo & 0x00004000) !== 0) score += xPenalty;
    if ((pLo & 0x00008000) !== 0) score -= cPenalty;
    else if ((oLo & 0x00008000) !== 0) score += cPenalty;
    if ((pLo & 0x00000040) !== 0) score -= cPenalty;
    else if ((oLo & 0x00000040) !== 0) score += cPenalty;
  } else if ((pLo & 0x00000080) !== 0) {
    if ((pLo & 0x00004000) !== 0) score += 160;
    if ((oLo & 0x00004000) !== 0) score -= 40;
  } else {
    if ((oLo & 0x00004000) !== 0) score -= 160;
    if ((pLo & 0x00004000) !== 0) score += 40;
  }

  // a8 (hi bit 24), X=b7 (hi bit 17), C=a7(16), b8(25)
  if ((occHi & 0x01000000) === 0) {
    if ((pHi & 0x00020000) !== 0) score -= xPenalty;
    else if ((oHi & 0x00020000) !== 0) score += xPenalty;
    if ((pHi & 0x00010000) !== 0) score -= cPenalty;
    else if ((oHi & 0x00010000) !== 0) score += cPenalty;
    if ((pHi & 0x02000000) !== 0) score -= cPenalty;
    else if ((oHi & 0x02000000) !== 0) score += cPenalty;
  } else if ((pHi & 0x01000000) !== 0) {
    if ((pHi & 0x00020000) !== 0) score += 160;
    if ((oHi & 0x00020000) !== 0) score -= 40;
  } else {
    if ((oHi & 0x00020000) !== 0) score -= 160;
    if ((pHi & 0x00020000) !== 0) score += 40;
  }

  // h8 (hi bit 31), X=g7 (hi bit 22), C=h7(23), g8(30)
  if ((occHi & 0x80000000) === 0) {
    if ((pHi & 0x00400000) !== 0) score -= xPenalty;
    else if ((oHi & 0x00400000) !== 0) score += xPenalty;
    if ((pHi & 0x00800000) !== 0) score -= cPenalty;
    else if ((oHi & 0x00800000) !== 0) score += cPenalty;
    if ((pHi & 0x40000000) !== 0) score -= cPenalty;
    else if ((oHi & 0x40000000) !== 0) score += cPenalty;
  } else if ((pHi & 0x80000000) !== 0) {
    if ((pHi & 0x00400000) !== 0) score += 160;
    if ((oHi & 0x00400000) !== 0) score -= 40;
  } else {
    if ((oHi & 0x00400000) !== 0) score -= 160;
    if ((pHi & 0x00400000) !== 0) score += 40;
  }

  return score;
}

// 周囲 8 マスに空きがある石（開放石 / フロンティア）を並列計算
function potentialMobilityAndFrontier(pLo: number, pHi: number, oLo: number, oHi: number): number {
  const eLo = ~(pLo | oLo);
  const eHi = ~(pHi | oHi);

  // 空きマスを 8 方向に広げたマスク
  let adjLo = ((eLo << 1) & 0xfefefefe) | ((eLo >>> 1) & 0x7f7f7f7f) | (eLo << 8) | (eLo >>> 8) | (eHi << 24);
  let adjHi = ((eHi << 1) & 0xfefefefe) | ((eHi >>> 1) & 0x7f7f7f7f) | (eHi << 8) | (eLo >>> 24) | (eHi >>> 8);
  adjLo |= ((eLo << 9) & 0xfefefefe) | (((eLo >>> 9) | (eHi << 23)) & 0x7f7f7f7f) | ((eLo << 7) & 0x7f7f7f7f) | (((eLo >>> 7) | (eHi << 25)) & 0xfefefefe);
  adjHi |= (((eHi << 9) | (eLo >>> 23)) & 0xfefefefe) | ((eHi >>> 9) & 0x7f7f7f7f) | (((eHi << 7) | (eLo >>> 25)) & 0x7f7f7f7f) | ((eHi >>> 7) & 0xfefefefe);

  const myFront = popcnt32(pLo & adjLo) + popcnt32(pHi & adjHi);
  const opFront = popcnt32(oLo & adjLo) + popcnt32(oHi & adjHi);
  return opFront - myFront;
}

// 高速・確実な確定石カウント（角からの 3 方向伝播）
function stableDiscs(cLo: number, cHi: number): number {
  let sLo = cLo & CORNER_MASK_LO;
  let sHi = cHi & CORNER_MASK_HI;
  if ((sLo | sHi) === 0) return 0;

  // 4 方向: 水平・垂直・斜め。各角から端・既確定石に沿う石を伝播させる（簡易・高速）
  for (let pass = 0; pass < 3; pass++) {
    const prevLo = sLo;
    const prevHi = sHi;
    // 上下左右どちらかが境界または確定石であるもの（水平＋垂直の支持）
    const hSupLo = 0x81818181 | ((sLo << 1) & 0xfefefefe) | ((sLo >>> 1) & 0x7f7f7f7f);
    const hSupHi = 0x81818181 | ((sHi << 1) & 0xfefefefe) | ((sHi >>> 1) & 0x7f7f7f7f);
    const vSupLo = 0x000000ff | (sLo << 8) | (sLo >>> 8) | (sHi << 24);
    const vSupHi = 0xff000000 | (sHi << 8) | (sLo >>> 24) | (sHi >>> 8);
    // 左上〜右下斜め（境界または確定石）
    const d1SupLo = 0x010101ff | ((sLo << 9) & 0xfefefefe) | (((sLo >>> 9) | (sHi << 23)) & 0x7f7f7f7f);
    const d1SupHi = 0xff808080 | (((sHi << 9) | (sLo >>> 23)) & 0xfefefefe) | ((sHi >>> 9) & 0x7f7f7f7f);
    // 右上〜左下斜め
    const d2SupLo = 0x808080ff | ((sLo << 7) & 0x7f7f7f7f) | (((sLo >>> 7) | (sHi << 25)) & 0xfefefefe);
    const d2SupHi = 0xff010101 | (((sHi << 7) | (sLo >>> 25)) & 0x7f7f7f7f) | ((sHi >>> 7) & 0xfefefefe);

    sLo |= cLo & hSupLo & vSupLo & d1SupLo & d2SupLo;
    sHi |= cHi & hSupHi & vSupHi & d1SupHi & d2SupHi;
    if (sLo === prevLo && sHi === prevHi) break;
  }
  return popcnt32(sLo) + popcnt32(sHi);
}

// 盤面評価値（手番 p から見た値。1 石差 ≒ 100 前後ではないが終盤に連続接続）
function evaluate(pLo: number, pHi: number, oLo: number, oHi: number, myMob: number, opMob: number, opCanCorner: number, empties: number): number {
  const myCount = popcnt32(pLo) + popcnt32(pHi);
  const opCount = popcnt32(oLo) + popcnt32(oHi);
  if (myCount === 0) return -30000;
  if (opCount === 0) return 30000;
  if (empties === 0 || (myMob === 0 && opMob === 0)) {
    const diff = myCount - opCount;
    return diff > 0 ? MATE + diff * 100 : diff < 0 ? -MATE + diff * 100 : 0;
  }

  // ステージ判定: 0=序盤(44+), 1=中盤(19..43), 2=終盤手前(1..18)
  const stage = empties >= 44 ? 0 : empties >= 19 ? 1 : 2;
  const edgeTbl = stage === 0 ? EDGE_EARLY : stage === 1 ? EDGE_MID : EDGE_LATE;

  // 4 辺のパターン評価
  const r0 = BIT_TO_B3[pLo & 0xff] + 2 * BIT_TO_B3[oLo & 0xff];
  const r7 = BIT_TO_B3[(pHi >>> 24) & 0xff] + 2 * BIT_TO_B3[(oHi >>> 24) & 0xff];
  const c0 = BIT_TO_B3[extractCol(pLo, pHi, 0)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 0)];
  const c7 = BIT_TO_B3[extractCol(pLo, pHi, 7)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 7)];
  let score = edgeTbl[r0] + edgeTbl[r7] + edgeTbl[c0] + edgeTbl[c7];

  // 内側ラインのパターン評価
  const r1 = BIT_TO_B3[(pLo >>> 8) & 0xff] + 2 * BIT_TO_B3[(oLo >>> 8) & 0xff];
  const r6 = BIT_TO_B3[(pHi >>> 16) & 0xff] + 2 * BIT_TO_B3[(oHi >>> 16) & 0xff];
  const c1 = BIT_TO_B3[extractCol(pLo, pHi, 1)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 1)];
  const c6 = BIT_TO_B3[extractCol(pLo, pHi, 6)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 6)];
  const r2 = BIT_TO_B3[(pLo >>> 16) & 0xff] + 2 * BIT_TO_B3[(oLo >>> 16) & 0xff];
  const r5 = BIT_TO_B3[(pHi >>> 8) & 0xff] + 2 * BIT_TO_B3[(oHi >>> 8) & 0xff];
  const c2 = BIT_TO_B3[extractCol(pLo, pHi, 2)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 2)];
  const c5 = BIT_TO_B3[extractCol(pLo, pHi, 5)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 5)];
  const r3 = BIT_TO_B3[(pLo >>> 24) & 0xff] + 2 * BIT_TO_B3[(oLo >>> 24) & 0xff];
  const r4 = BIT_TO_B3[pHi & 0xff] + 2 * BIT_TO_B3[oHi & 0xff];
  const c3 = BIT_TO_B3[extractCol(pLo, pHi, 3)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 3)];
  const c4 = BIT_TO_B3[extractCol(pLo, pHi, 4)] + 2 * BIT_TO_B3[extractCol(oLo, oHi, 4)];
  const d1 = BIT_TO_B3[extractDiagA1H8(pLo, pHi)] + 2 * BIT_TO_B3[extractDiagA1H8(oLo, oHi)];
  const d2 = BIT_TO_B3[extractDiagH1A8(pLo, pHi)] + 2 * BIT_TO_B3[extractDiagH1A8(oLo, oHi)];

  const lineScale = stage === 0 ? 0.55 : stage === 1 ? 0.72 : 0.45;
  let inner =
    ROW2_MID[r1] + ROW2_MID[r6] + ROW2_MID[c1] + ROW2_MID[c6] +
    ROW3_MID[r2] + ROW3_MID[r5] + ROW3_MID[c2] + ROW3_MID[c5] +
    ROW4_MID[r3] + ROW4_MID[r4] + ROW4_MID[c3] + ROW4_MID[c4] +
    DIAG8_MID[d1] + DIAG8_MID[d2];
  // 序中盤の角 X・C 重みを適切に抑え、二重評価になり過ぎないよう補正
  score += Math.round(inner * lineScale * 0.5);

  // 角空時の X・C 打ちの厳格な補正
  const xPen = stage === 0 ? 480 : stage === 1 ? 420 : 210;
  const cPen = stage === 0 ? 115 : stage === 1 ? 95 : 45;
  score += cornerXAdjustment(pLo, pHi, oLo, oHi, xPen, cPen);

  // 確定石の追加ボーナス（角からの斜め伝播分）
  if (((pLo | oLo) & CORNER_MASK_LO) !== 0 || ((pHi | oHi) & CORNER_MASK_HI) !== 0) {
    const mySt = stableDiscs(pLo, pHi);
    const opSt = stableDiscs(oLo, oHi);
    score += (mySt - opSt) * (stage === 0 ? 90 : stage === 1 ? 135 : 195);
  }

  // 着手可能数（モビリティ）: 序中盤で最重要！
  const mobW = stage === 0 ? 105 : stage === 1 ? 118 : 88;
  score += (myMob - opMob) * mobW;
  // 相手の角取り手を直接強く減点（次のターンに角を取られるのを見逃さない）
  if (opCanCorner > 0) score -= opCanCorner * 340;
  if (myMob === 0) score -= 420; // パスを強いられる大きな不利
  if (opMob === 0) score += 420; // 相手にパスを強いる大きな有利

  // 開放度（フロンティア石差）
  const frontW = stage === 0 ? 52 : stage === 1 ? 38 : 16;
  score += potentialMobilityAndFrontier(pLo, pHi, oLo, oHi) * frontW;

  // 偶奇理論（終盤手前で奇数空きの象限に手番を持ち込むのが有利）
  if (empties <= 28) {
    const eLo = ~(pLo | oLo);
    const eHi = ~(pHi | oHi);
    const qOdd =
      (popcnt32(eLo & QUAD_TL_LO) & 1) +
      (popcnt32(eLo & QUAD_TR_LO) & 1) +
      (popcnt32(eHi & QUAD_BL_HI) & 1) +
      (popcnt32(eHi & QUAD_BR_HI) & 1);
    const parityW = empties <= 18 ? 68 : 34;
    // 奇数空き象限は、そこに最後に打てる側（手番側が偶数残りなら不利、奇数残りなら有利）
    if ((empties & 1) === 1) score += qOdd * parityW;
    else score -= qOdd * (parityW * 0.5);
  }

  // 石数差（序盤は取りすぎると不利、終盤にかけてプラスへ）
  if (stage === 0) {
    score -= (myCount - opCount) * 14;
  } else if (stage === 1 && empties > 26) {
    score -= (myCount - opCount) * 6;
  } else {
    score += (myCount - opCount) * (empties <= 12 ? 42 : 12);
  }

  return score | 0;
}

// ---- D4 対称変換と定石ブック（200+ 手筋の展開済み） ----

function transformSq(sq: number, sym: number): number {
  let r = sq >>> 3;
  let c = sq & 7;
  if ((sym & 4) !== 0) { const t = r; r = c; c = t; }
  if ((sym & 2) !== 0) r = 7 - r;
  if ((sym & 1) !== 0) c = 7 - c;
  return (r << 3) | c;
}

function transformBB(lo: number, hi: number, sym: number): [number, number] {
  let rLo = 0;
  let rHi = 0;
  let t = lo;
  while (t !== 0) {
    const b = t & -t;
    const ns = transformSq(31 - Math.clz32(b), sym);
    if (ns < 32) rLo |= 1 << ns;
    else rHi |= 1 << (ns - 32);
    t ^= b;
  }
  t = hi;
  while (t !== 0) {
    const b = t & -t;
    const ns = transformSq(32 + 31 - Math.clz32(b), sym);
    if (ns < 32) rLo |= 1 << ns;
    else rHi |= 1 << (ns - 32);
    t ^= b;
  }
  return [rLo >>> 0, rHi >>> 0];
}

// 定石キー: 8 対称のうち最小の (pLo, pHi, oLo, oHi) とそのときの sym を返す
function canonicalize(pLo: number, pHi: number, oLo: number, oHi: number): { key: string; sym: number } {
  let bestKey = "";
  let bestSym = 0;
  for (let sym = 0; sym < 8; sym++) {
    const [tpLo, tpHi] = transformBB(pLo, pHi, sym);
    const [toLo, toHi] = transformBB(oLo, oHi, sym);
    const k =
      tpLo.toString(36) + "," + tpHi.toString(36) + "," +
      toLo.toString(36) + "," + toHi.toString(36);
    if (sym === 0 || k < bestKey) {
      bestKey = k;
      bestSym = sym;
    }
  }
  return { key: bestKey, sym: bestSym };
}

function invSym(sym: number): number {
  for (let s = 0; s < 8; s++) {
    if (transformSq(transformSq(1, sym), s) === 1 && transformSq(transformSq(11, sym), s) === 11) {
      return s;
    }
  }
  return sym;
}

const INV_SYM = [0, 1, 2, 3, 4, 5, 6, 7].map(invSym);

// 代表的な強豪定石（f5 始まり、世界戦・Edax 系で広く指される健全な虎・ローズ・斜め取り中心）
const BOOK_LINES: readonly string[] = [
  // 虎 (Tiger) 系（最頻出・最堅実）
  "f5d6c3d3c4f4f6f3e6e7d7c5b4b5c6",
  "f5d6c3d3c4f4f6f3e6e7d7g5g4",
  "f5d6c3d3c4f4c5f6e6e3",
  "f5d6c3d3c4f4c5b4c6f6",
  "f5d6c3d3c4f4e3d2c5e6",
  "f5d6c3d3c4f4f6g5e6d7e3",
  "f5d6c3d3c4f4c5d2c6f6",
  "f5d6c3d3c4f4f3d2e3c5",
  "f5d6c3d3c4f4f6f3e6e7d7e8",
  "f5d6c3d3c4f4f6g4f3e3",
  "f5d6c3d3c4f4f6e6f3d7",
  // ローズ (Rose) / ローズ v ティッシュ 系
  "f5d6c3d3c4f4f6g5g4h5f3e3",
  "f5d6c3d3c4f4f6g5e6d7g4",
  "f5d6c3d3c4f4f6f3d2c5",
  "f5d6c3d3c4f4e6f6e3f3",
  "f5d6c3d3c4f4f6e3c5d2",
  "f5d6c3d3c4f4f6g5f7",
  // リーダースタイガー / バッファロー / カウ (縦取りを除く健全変化)
  "f5d6c4g5f4f6e6d7c6",
  "f5d6c3d3c4f4f6f3e3d2",
  "f5d6c3d3c4b3f4c5",
  "f5d6c3d3c4f4b3c5",
  "f5d6c3d3c4f4d2c5b5",
  // 斜め取り (Diagonal) / スネーク / ビル
  "f5f6e6f4g5d6c5c4d3",
  "f5f6e6f4e3d6c5c6d7",
  "f5f6e6f4g5f3e3d6",
  "f5f6e6d6c5f4e3c4",
  "f5f6e6f4e3c5d6c6f3",
  "f5f6e6f4c5d6e7f7",
  "f5f6e6f4g5g6f3d6",
  "f5f6e6f4e3g6f7",
  "f5f6e6f4g6e3d6c5",
  "f5f6e6f4e3g5g4h5",
  "f5f6e6f4e3c5c4b4",
  "f5f6e6f4g5c5d6e7",
];

// key -> 推奨手（正準座標系）のリスト
const BOOK = new Map<string, number[]>();

(function initBook() {
  for (const line of BOOK_LINES) {
    let s = initialState();
    for (let i = 0; i + 1 < line.length; i += 2) {
      const sq = parseSq(line.slice(i, i + 2));
      if (sq < 0) break;
      const [pLo, pHi, oLo, oHi] = getBitboards(s);
      const { key, sym } = canonicalize(pLo, pHi, oLo, oHi);
      const csq = transformSq(sq, sym);
      let arr = BOOK.get(key);
      if (!arr) {
        arr = [];
        BOOK.set(key, arr);
      }
      if (!arr.includes(csq)) arr.push(csq);
      const res = applyMove(s, sq);
      if (!res) break;
      const nt = nextTurnState(res.state);
      if (nt.over) break;
      s = nt.state;
    }
  }
})();

function probeBook(pLo: number, pHi: number, oLo: number, oHi: number, maxPly: number, empties: number): number {
  const ply = 60 - empties;
  if (ply >= maxPly) return -1;
  const { key, sym } = canonicalize(pLo, pHi, oLo, oHi);
  const candidates = BOOK.get(key);
  if (!candidates || candidates.length === 0) return -1;
  const inv = INV_SYM[sym];
  genMoves(pLo, pHi, oLo, oHi);
  const valid: number[] = [];
  for (let i = 0; i < candidates.length; i++) {
    const sq = transformSq(candidates[i], inv);
    const ok = sq < 32 ? ((_mvLo & (1 << sq)) !== 0) : ((_mvHi & (1 << (sq - 32))) !== 0);
    if (ok) valid.push(sq);
  }
  if (valid.length === 0) return -1;
  return valid[(Math.random() * valid.length) | 0];
}

// ---- 探索エンジン（PVS + TT + Killer/History + Fastest-First 終盤完全読み） ----

const MAX_PLY = 64;
const INF = 32000;
const TIME_CHECK_NODES = 64; // 時刻を確認する間隔
const SLICE_MS = 25;         // 続けて探索する時間。過ぎたら、画面の処理に戻る
const SPLIT_DEPTH = 4;       // 残りの深さがこれ以上の所で中断できる
const SPLIT_EMPTIES = 8;     // 終盤は、空きがこれ以上の所で中断できる
const MATE = 15000;          // 終局まで読めた評価値は ±(MATE + 石差 × 100)

// プライごとの事前確保バッファ（ゼロ GC）
const moveBuf = Array.from({ length: MAX_PLY + 2 }, () => new Int8Array(36));
const scoreBuf = Array.from({ length: MAX_PLY + 2 }, () => new Int32Array(36));
const killer1 = new Int8Array(MAX_PLY + 2);
const killer2 = new Int8Array(MAX_PLY + 2);
const historyTbl = new Int32Array(64);

let searchNodes = 0;
let searchDeadline = 0;
let searchAborted = false;
let nextCheck = 0;
let sliceEnd = 0;
let slicePaused = false;

function nowMs(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

function checkTimeout(): void {
  if (searchNodes < nextCheck) return;
  nextCheck = searchNodes + TIME_CHECK_NODES;
  const now = nowMs();
  if (now >= searchDeadline) searchAborted = true;
  if (now >= sliceEnd) slicePaused = true;
}

function beginSlice(): void {
  slicePaused = false;
  sliceEnd = nowMs() + SLICE_MS;
}

// ---- 超高速終盤ソルバー（残り 1〜3 空き専用 + Fastest-First + 確定石枝刈り） ----

const endMoves = Array.from({ length: 30 }, () => new Int8Array(24));
const endScores = Array.from({ length: 30 }, () => new Int32Array(24));

// 残り 1 空きの超高速評価
function solve1(pLo: number, pHi: number, oLo: number, oHi: number, sq: number): number {
  searchNodes++;
  computeFlips(sq, pLo, pHi, oLo, oHi);
  if ((_flLo | _flHi) !== 0) {
    const flipped = popcnt32(_flLo) + popcnt32(_flHi);
    const myCount = popcnt32(pLo) + popcnt32(pHi) + 1 + flipped;
    return 2 * myCount - 64;
  }
  computeFlips(sq, oLo, oHi, pLo, pHi);
  if ((_flLo | _flHi) !== 0) {
    const flipped = popcnt32(_flLo) + popcnt32(_flHi);
    const opCount = popcnt32(oLo) + popcnt32(oHi) + 1 + flipped;
    return 64 - 2 * opCount;
  }
  return popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
}

// 残り 2 空きの超高速評価（再帰・配列なし）
function solve2(
  pLo: number, pHi: number, oLo: number, oHi: number,
  sq1: number, sq2: number, alpha: number, beta: number, passed: boolean
): number {
  searchNodes++;
  let best = -65;
  let moved = false;

  computeFlips(sq1, pLo, pHi, oLo, oHi);
  if ((_flLo | _flHi) !== 0) {
    moved = true;
    const fLo = _flLo;
    const fHi = _flHi;
    const mLo = sq1 < 32 ? ((1 << sq1) >>> 0) : 0;
    const mHi = sq1 >= 32 ? ((1 << (sq1 - 32)) >>> 0) : 0;
    const sc = -solve1((oLo & ~fLo) >>> 0, (oHi & ~fHi) >>> 0, (pLo | mLo | fLo) >>> 0, (pHi | mHi | fHi) >>> 0, sq2);
    if (sc >= beta) return sc;
    if (sc > alpha) alpha = sc;
    best = sc;
  }

  computeFlips(sq2, pLo, pHi, oLo, oHi);
  if ((_flLo | _flHi) !== 0) {
    moved = true;
    const fLo = _flLo;
    const fHi = _flHi;
    const mLo = sq2 < 32 ? ((1 << sq2) >>> 0) : 0;
    const mHi = sq2 >= 32 ? ((1 << (sq2 - 32)) >>> 0) : 0;
    const sc = -solve1((oLo & ~fLo) >>> 0, (oHi & ~fHi) >>> 0, (pLo | mLo | fLo) >>> 0, (pHi | mHi | fHi) >>> 0, sq1);
    if (sc > best) best = sc;
  }

  if (!moved) {
    if (passed) {
      return popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
    }
    return -solve2(oLo, oHi, pLo, pHi, sq1, sq2, -beta, -alpha, true);
  }
  return best;
}

// 合法手を endMoves[ply] に良さそうな順で並べ、数を返す
function orderEnd(
  pLo: number, pHi: number, oLo: number, oHi: number,
  mvLo: number, mvHi: number, empties: number, ttBest: number, ply: number
): number {
  const moves = endMoves[ply];
  let n = 0;
  let t = mvLo;
  while (t !== 0) { const b = t & -t; moves[n++] = 31 - Math.clz32(b); t ^= b; }
  t = mvHi;
  while (t !== 0) { const b = t & -t; moves[n++] = 32 + 31 - Math.clz32(b); t ^= b; }

  // 並べ替え（残り 5 空き以上: TT 手 + Fastest-First 相手着手数最小 + 角優先）
  if (n > 1 && empties >= 5) {
    const scores = endScores[ply];
    for (let i = 0; i < n; i++) {
      const sq = moves[i];
      if (sq === ttBest) {
        scores[i] = 100000;
        continue;
      }
      computeFlips(sq, pLo, pHi, oLo, oHi);
      const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
      const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
      const npLo = (pLo | mLo | _flLo) >>> 0;
      const npHi = (pHi | mHi | _flHi) >>> 0;
      const noLo = (oLo & ~_flLo) >>> 0;
      const noHi = (oHi & ~_flHi) >>> 0;
      genMoves(noLo, noHi, npLo, npHi);
      const opMob = popcnt32(_mvLo) + popcnt32(_mvHi);
      // Fastest-First + 象限偶奇 + 角ボーナス
      let sc = -opMob * 64 + (SQ_ORDER_WEIGHT[sq] >> 3);
      if (sq === 0 || sq === 7 || sq === 56 || sq === 63) sc += 320;
      scores[i] = sc;
    }
    for (let i = 1; i < n; i++) {
      const cm = moves[i];
      const cs = scores[i];
      let j = i - 1;
      while (j >= 0 && scores[j] < cs) {
        moves[j + 1] = moves[j];
        scores[j + 1] = scores[j];
        j--;
      }
      moves[j + 1] = cm;
      scores[j + 1] = cs;
    }
  } else if (n > 1) {
    // 浅い終盤は静的重みで簡易並び替え
    const scores = endScores[ply];
    for (let i = 0; i < n; i++) scores[i] = SQ_ORDER_WEIGHT[moves[i]];
    for (let i = 1; i < n; i++) {
      const cm = moves[i];
      const cs = scores[i];
      let j = i - 1;
      while (j >= 0 && scores[j] < cs) {
        moves[j + 1] = moves[j];
        scores[j + 1] = scores[j];
        j--;
      }
      moves[j + 1] = cm;
      scores[j + 1] = cs;
    }
  }
  return n;
}

// 終盤完全読み（石差または WDL）
function solveEndgame(
  pLo: number, pHi: number, oLo: number, oHi: number,
  hLo: number, hHi: number,
  empties: number, alpha: number, beta: number, passed: boolean, ply: number
): number {
  searchNodes++;
  checkTimeout();
  if (searchAborted) return 0;

  if (empties === 0) {
    return popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
  }

  // 残り 1・2 空きは専用高速関数へ
  if (empties === 1) {
    const eLo = ~(pLo | oLo);
    const eHi = ~(pHi | oHi);
    const sq = eLo !== 0 ? ctz32(eLo) : 32 + ctz32(eHi);
    return solve1(pLo, pHi, oLo, oHi, sq);
  }
  if (empties === 2) {
    let eLo = ~(pLo | oLo);
    let eHi = ~(pHi | oHi);
    let sq1 = -1;
    let sq2 = -1;
    if (eLo !== 0) {
      const b1 = eLo & -eLo;
      sq1 = 31 - Math.clz32(b1);
      eLo ^= b1;
      if (eLo !== 0) sq2 = ctz32(eLo);
      else sq2 = 32 + ctz32(eHi);
    } else {
      const b1 = eHi & -eHi;
      sq1 = 32 + 31 - Math.clz32(b1);
      eHi ^= b1;
      sq2 = 32 + ctz32(eHi);
    }
    return solve2(pLo, pHi, oLo, oHi, sq1, sq2, alpha, beta, passed);
  }

  // TT 参照（終盤 6 以上）
  let ttBest = -1;
  const origAlpha = alpha;
  if (empties >= 6) {
    const idx = hLo & TT_MASK;
    const rawFlag = ttFlag[idx];
    if (rawFlag !== TT_NONE && ttKeyLo[idx] === (hLo >>> 0) && ttKeyHi[idx] === (hHi >>> 0)) {
      ttBest = ttMove[idx];
      if ((rawFlag & TT_END_BIT) !== 0 && ttDepth[idx] >= empties) {
        const s = ttScore[idx];
        const f = rawFlag & 3;
        if (f === TT_EXACT) return s;
        if (f === TT_LOWER && s > alpha) alpha = s;
        else if (f === TT_UPPER && s < beta) beta = s;
        if (alpha >= beta) return s;
      }
    }
  }

  genMoves(pLo, pHi, oLo, oHi);
  const mvLo = _mvLo;
  const mvHi = _mvHi;

  if ((mvLo | mvHi) === 0) {
    if (passed) {
      return popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
    }
    return -solveEndgame(oLo, oHi, pLo, pHi, hHi, hLo, empties, -beta, -alpha, true, ply + 1);
  }

  // 確定石上限カット（深い枝では十分効く）
  if (empties >= 8 && ((oLo & CORNER_MASK_LO) | (oHi & CORNER_MASK_HI)) !== 0) {
    const opStable = stableDiscs(oLo, oHi);
    const upper = 64 - 2 * opStable;
    if (upper <= alpha) return upper;
  }

  const moves = endMoves[ply];
  const n = orderEnd(pLo, pHi, oLo, oHi, mvLo, mvHi, empties, ttBest, ply);
  let bestScore = -65;
  let bestMove = moves[0];

  for (let i = 0; i < n; i++) {
    const sq = moves[i];
    computeFlips(sq, pLo, pHi, oLo, oHi);
    const fLo = _flLo;
    const fHi = _flHi;
    const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
    const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
    const npLo = (pLo | mLo | fLo) >>> 0;
    const npHi = (pHi | mHi | fHi) >>> 0;
    const noLo = (oLo & ~fLo) >>> 0;
    const noHi = (oHi & ~fHi) >>> 0;

    let nhLo = hLo ^ Z_P_LO[sq];
    let nhHi = hHi ^ Z_P_HI[sq];
    if (empties >= 6) {
      let ft = fLo;
      while (ft !== 0) { const b = ft & -ft; const k = 31 - Math.clz32(b); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; ft ^= b; }
      ft = fHi;
      while (ft !== 0) { const b = ft & -ft; const k = 32 + 31 - Math.clz32(b); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; ft ^= b; }
    }

    const sc = -solveEndgame(noLo, noHi, npLo, npHi, nhHi >>> 0, nhLo >>> 0, empties - 1, -beta, -alpha, false, ply + 1);
    if (searchAborted) return 0;

    if (sc > bestScore) {
      bestScore = sc;
      bestMove = sq;
      if (sc > alpha) {
        alpha = sc;
        if (alpha >= beta) {
          if (empties >= 6) ttStore(hLo, hHi, empties, TT_LOWER | TT_END_BIT, bestScore, bestMove);
          return bestScore;
        }
      }
    }
  }

  if (empties >= 6) {
    ttStore(hLo, hHi, empties, (bestScore <= origAlpha ? TT_UPPER : TT_EXACT) | TT_END_BIT, bestScore, bestMove);
  }
  return bestScore;
}

// ---- 中盤 PVS（Principal Variation Search） ----

// 合法手を moveBuf[ply] に良さそうな順で並べ、数を返す
function orderMid(
  pLo: number, pHi: number, oLo: number, oHi: number,
  mvLo: number, mvHi: number, depth: number, ttBest: number, ply: number
): number {
  const moves = moveBuf[ply];
  const scores = scoreBuf[ply];
  let n = 0;
  let t = mvLo;
  while (t !== 0) { const b = t & -t; moves[n++] = 31 - Math.clz32(b); t ^= b; }
  t = mvHi;
  while (t !== 0) { const b = t & -t; moves[n++] = 32 + 31 - Math.clz32(b); t ^= b; }

  // 並べ替え（TT 最善手 > 角 > 1 手先相手着手数 + Killer + History + 静的重み）
  const k1 = killer1[ply];
  const k2 = killer2[ply];
  const useMobOrder = depth >= 4;
  for (let i = 0; i < n; i++) {
    const sq = moves[i];
    if (sq === ttBest) {
      scores[i] = 10000000;
      continue;
    }
    let sc = SQ_ORDER_WEIGHT[sq] * 8 + (historyTbl[sq] >> 2);
    if (sq === k1) sc += 2400;
    else if (sq === k2) sc += 1400;
    if (useMobOrder) {
      computeFlips(sq, pLo, pHi, oLo, oHi);
      const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
      const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
      const npLo = (pLo | mLo | _flLo) >>> 0;
      const npHi = (pHi | mHi | _flHi) >>> 0;
      const noLo = (oLo & ~_flLo) >>> 0;
      const noHi = (oHi & ~_flHi) >>> 0;
      genMoves(noLo, noHi, npLo, npHi);
      const opM = popcnt32(_mvLo) + popcnt32(_mvHi);
      const opCorner = popcnt32(_mvLo & CORNER_MASK_LO) + popcnt32(_mvHi & CORNER_MASK_HI);
      sc -= opM * 260 + opCorner * 5500;
    }
    scores[i] = sc;
  }

  for (let i = 1; i < n; i++) {
    const cm = moves[i];
    const cs = scores[i];
    let j = i - 1;
    while (j >= 0 && scores[j] < cs) {
      moves[j + 1] = moves[j];
      scores[j + 1] = scores[j];
      j--;
    }
    moves[j + 1] = cm;
    scores[j + 1] = cs;
  }
  return n;
}

function negamax(
  pLo: number, pHi: number, oLo: number, oHi: number,
  hLo: number, hHi: number,
  depth: number, empties: number, alpha: number, beta: number,
  passed: boolean, ply: number
): number {
  searchNodes++;
  checkTimeout();
  if (searchAborted) return 0;

  if (empties === 0) {
    const diff = popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
    return diff > 0 ? MATE + diff * 100 : diff < 0 ? -MATE + diff * 100 : 0;
  }

  const origAlpha = alpha;
  const isPv = beta - alpha > 1;
  let ttBest = -1;

  // TT 参照
  if (depth >= 2) {
    const idx = hLo & TT_MASK;
    const rawFlag = ttFlag[idx];
    if (rawFlag !== TT_NONE && ttKeyLo[idx] === (hLo >>> 0) && ttKeyHi[idx] === (hHi >>> 0)) {
      ttBest = ttMove[idx];
      if (!isPv && (rawFlag & TT_END_BIT) === 0 && ttDepth[idx] >= depth) {
        const s = ttScore[idx];
        const f = rawFlag & 3;
        if (f === TT_EXACT) return s;
        if (f === TT_LOWER && s >= beta) return s;
        if (f === TT_UPPER && s <= alpha) return s;
      }
    }
  }

  genMoves(pLo, pHi, oLo, oHi);
  const mvLo = _mvLo;
  const mvHi = _mvHi;
  const myMob = popcnt32(mvLo) + popcnt32(mvHi);

  if (myMob === 0) {
    genMoves(oLo, oHi, pLo, pHi);
    const opMob = popcnt32(_mvLo) + popcnt32(_mvHi);
    if (passed || opMob === 0) {
      const diff = popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
      return diff > 0 ? MATE + diff * 100 : diff < 0 ? -MATE + diff * 100 : 0;
    }
    return -negamax(oLo, oHi, pLo, pHi, hHi, hLo, depth, empties, -beta, -alpha, true, ply + 1);
  }

  if (depth <= 0) {
    genMoves(oLo, oHi, pLo, pHi);
    const opMob = popcnt32(_mvLo) + popcnt32(_mvHi);
    const opCanCorner = popcnt32(_mvLo & CORNER_MASK_LO) + popcnt32(_mvHi & CORNER_MASK_HI);
    return evaluate(pLo, pHi, oLo, oHi, myMob, opMob, opCanCorner, empties);
  }

  const moves = moveBuf[ply];
  const n = orderMid(pLo, pHi, oLo, oHi, mvLo, mvHi, depth, ttBest, ply);
  let bestScore = -INF;
  let bestMove = moves[0];

  for (let i = 0; i < n; i++) {
    const sq = moves[i];
    computeFlips(sq, pLo, pHi, oLo, oHi);
    const fLo = _flLo;
    const fHi = _flHi;
    const mLo = sq < 32 ? ((1 << sq) >>> 0) : 0;
    const mHi = sq >= 32 ? ((1 << (sq - 32)) >>> 0) : 0;
    const npLo = (pLo | mLo | fLo) >>> 0;
    const npHi = (pHi | mHi | fHi) >>> 0;
    const noLo = (oLo & ~fLo) >>> 0;
    const noHi = (oHi & ~fHi) >>> 0;

    let nhLo = hLo ^ Z_P_LO[sq];
    let nhHi = hHi ^ Z_P_HI[sq];
    let ft = fLo;
    while (ft !== 0) { const b = ft & -ft; const k = 31 - Math.clz32(b); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; ft ^= b; }
    ft = fHi;
    while (ft !== 0) { const b = ft & -ft; const k = 32 + 31 - Math.clz32(b); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; ft ^= b; }

    let sc: number;
    if (i === 0) {
      sc = -negamax(noLo, noHi, npLo, npHi, nhHi >>> 0, nhLo >>> 0, depth - 1, empties - 1, -beta, -alpha, false, ply + 1);
    } else {
      // LMR（深い非 PV の後方手のみ軽く短縮し、fail-high 時は必ずフル再探索）
      let reduce = 0;
      if (!isPv && depth >= 4 && i >= 4 && sq !== 0 && sq !== 7 && sq !== 56 && sq !== 63) {
        reduce = i >= 8 ? 2 : 1;
      }
      sc = -negamax(noLo, noHi, npLo, npHi, nhHi >>> 0, nhLo >>> 0, depth - 1 - reduce, empties - 1, -alpha - 1, -alpha, false, ply + 1);
      if (!searchAborted && sc > alpha && (reduce > 0 || sc < beta)) {
        sc = -negamax(noLo, noHi, npLo, npHi, nhHi >>> 0, nhLo >>> 0, depth - 1, empties - 1, -beta, -alpha, false, ply + 1);
      }
    }

    if (searchAborted) return 0;

    if (sc > bestScore) {
      bestScore = sc;
      bestMove = sq;
      if (sc > alpha) {
        alpha = sc;
        if (alpha >= beta) {
          if (sq !== killer1[ply]) {
            killer2[ply] = killer1[ply];
            killer1[ply] = sq;
          }
          historyTbl[sq] += depth * depth;
          ttStore(hLo, hHi, depth, TT_LOWER, bestScore, bestMove);
          return bestScore;
        }
      }
    }
  }

  ttStore(hLo, hHi, depth, bestScore <= origAlpha ? TT_UPPER : TT_EXACT, bestScore, bestMove);
  return bestScore;
}

// ---- 中断できる探索 ----
// 浅い所は negamax・solveEndgame に任せ、深い所だけをジェネレーターにする

type Steps<T> = Generator<undefined, T, undefined>;

interface Child {
  pLo: number; pHi: number; oLo: number; oHi: number; // 相手の番から見た盤
  hLo: number; hHi: number;
}

function play(pLo: number, pHi: number, oLo: number, oHi: number, hLo: number, hHi: number, sq: number): Child {
  computeFlips(sq, pLo, pHi, oLo, oHi);
  const fLo = _flLo;
  const fHi = _flHi;
  const mLo = sq < 32 ? (1 << sq) : 0;
  const mHi = sq >= 32 ? (1 << (sq - 32)) : 0;
  let nhLo = hLo ^ Z_P_LO[sq];
  let nhHi = hHi ^ Z_P_HI[sq];
  for (let t = fLo; t !== 0; t &= t - 1) { const k = ctz32(t); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; }
  for (let t = fHi; t !== 0; t &= t - 1) { const k = 32 + ctz32(t); nhLo ^= Z_P_LO[k] ^ Z_O_LO[k]; nhHi ^= Z_P_HI[k] ^ Z_O_HI[k]; }
  return {
    pLo: (oLo & ~fLo) >>> 0, pHi: (oHi & ~fHi) >>> 0,
    oLo: (pLo | mLo | fLo) >>> 0, oHi: (pHi | mHi | fHi) >>> 0,
    hLo: nhHi >>> 0, hHi: nhLo >>> 0,
  };
}

// 置換表にあれば、その位置。なければ -1
function ttFind(hLo: number, hHi: number): number {
  const idx = hLo & TT_MASK;
  return ttFlag[idx] !== TT_NONE && ttKeyLo[idx] === hLo && ttKeyHi[idx] === hHi ? idx : -1;
}

function* solveSteps(
  pLo: number, pHi: number, oLo: number, oHi: number, hLo: number, hHi: number,
  empties: number, alpha: number, beta: number, passed: boolean, ply: number
): Steps<number> {
  if (empties < SPLIT_EMPTIES) return solveEndgame(pLo, pHi, oLo, oHi, hLo, hHi, empties, alpha, beta, passed, ply);
  searchNodes++;
  checkTimeout();
  if (slicePaused) { yield; beginSlice(); }
  if (searchAborted) return 0;

  const origAlpha = alpha;
  const idx = ttFind(hLo, hHi);
  const ttBest = idx >= 0 ? ttMove[idx] : -1;
  if (idx >= 0 && (ttFlag[idx] & TT_END_BIT) !== 0 && ttDepth[idx] >= empties) {
    const s = ttScore[idx];
    const f = ttFlag[idx] & 3;
    if (f === TT_EXACT) return s;
    if (f === TT_LOWER && s > alpha) alpha = s;
    else if (f === TT_UPPER && s < beta) beta = s;
    if (alpha >= beta) return s;
  }

  genMoves(pLo, pHi, oLo, oHi);
  const mvLo = _mvLo;
  const mvHi = _mvHi;
  if ((mvLo | mvHi) === 0) {
    if (passed) return popcnt32(pLo) + popcnt32(pHi) - popcnt32(oLo) - popcnt32(oHi);
    return -(yield* solveSteps(oLo, oHi, pLo, pHi, hHi, hLo, empties, -beta, -alpha, true, ply + 1));
  }
  if (((oLo & CORNER_MASK_LO) | (oHi & CORNER_MASK_HI)) !== 0) {
    const upper = 64 - 2 * stableDiscs(oLo, oHi);
    if (upper <= alpha) return upper;
  }

  const moves = endMoves[ply];
  const n = orderEnd(pLo, pHi, oLo, oHi, mvLo, mvHi, empties, ttBest, ply);
  let bestScore = -65;
  let bestMove = moves[0];
  for (let i = 0; i < n; i++) {
    const c = play(pLo, pHi, oLo, oHi, hLo, hHi, moves[i]);
    const sc = -(yield* solveSteps(c.pLo, c.pHi, c.oLo, c.oHi, c.hLo, c.hHi, empties - 1, -beta, -alpha, false, ply + 1));
    if (searchAborted) return 0;
    if (sc > bestScore) {
      bestScore = sc;
      bestMove = moves[i];
      if (sc > alpha) alpha = sc;
      if (alpha >= beta) break;
    }
  }
  const flag = bestScore >= beta ? TT_LOWER : bestScore <= origAlpha ? TT_UPPER : TT_EXACT;
  ttStore(hLo, hHi, empties, flag | TT_END_BIT, bestScore, bestMove);
  return bestScore;
}

function* negamaxSteps(
  pLo: number, pHi: number, oLo: number, oHi: number, hLo: number, hHi: number,
  depth: number, empties: number, alpha: number, beta: number, passed: boolean, ply: number
): Steps<number> {
  if (depth < SPLIT_DEPTH) return negamax(pLo, pHi, oLo, oHi, hLo, hHi, depth, empties, alpha, beta, passed, ply);
  searchNodes++;
  checkTimeout();
  if (slicePaused) { yield; beginSlice(); }
  if (searchAborted) return 0;

  const origAlpha = alpha;
  const isPv = beta - alpha > 1;
  const idx = ttFind(hLo, hHi);
  const ttBest = idx >= 0 ? ttMove[idx] : -1;
  if (idx >= 0 && !isPv && (ttFlag[idx] & TT_END_BIT) === 0 && ttDepth[idx] >= depth) {
    const s = ttScore[idx];
    const f = ttFlag[idx] & 3;
    if (f === TT_EXACT || (f === TT_LOWER && s >= beta) || (f === TT_UPPER && s <= alpha)) return s;
  }

  genMoves(pLo, pHi, oLo, oHi);
  const mvLo = _mvLo;
  const mvHi = _mvHi;
  if ((mvLo | mvHi) === 0) {
    // 終局の判定は negamax に任せる
    if (passed) return negamax(pLo, pHi, oLo, oHi, hLo, hHi, depth, empties, alpha, beta, true, ply);
    return -(yield* negamaxSteps(oLo, oHi, pLo, pHi, hHi, hLo, depth, empties, -beta, -alpha, true, ply + 1));
  }

  const moves = moveBuf[ply];
  const n = orderMid(pLo, pHi, oLo, oHi, mvLo, mvHi, depth, ttBest, ply);
  let bestScore = -INF;
  let bestMove = moves[0];
  for (let i = 0; i < n; i++) {
    const sq = moves[i];
    const c = play(pLo, pHi, oLo, oHi, hLo, hHi, sq);
    const corner = sq === 0 || sq === 7 || sq === 56 || sq === 63;
    const reduce = !isPv && i >= 4 && !corner ? (i >= 8 ? 2 : 1) : 0;
    let sc = 0;
    if (i > 0) {
      sc = -(yield* negamaxSteps(c.pLo, c.pHi, c.oLo, c.oHi, c.hLo, c.hHi, depth - 1 - reduce, empties - 1, -alpha - 1, -alpha, false, ply + 1));
    }
    if (i === 0 || (!searchAborted && sc > alpha && (reduce > 0 || sc < beta))) {
      sc = -(yield* negamaxSteps(c.pLo, c.pHi, c.oLo, c.oHi, c.hLo, c.hHi, depth - 1, empties - 1, -beta, -alpha, false, ply + 1));
    }
    if (searchAborted) return 0;
    if (sc > bestScore) {
      bestScore = sc;
      bestMove = sq;
      if (sc > alpha) alpha = sc;
      if (alpha >= beta) {
        if (sq !== killer1[ply]) {
          killer2[ply] = killer1[ply];
          killer1[ply] = sq;
        }
        historyTbl[sq] += depth * depth;
        break;
      }
    }
  }
  const flag = bestScore >= beta ? TT_LOWER : bestScore <= origAlpha ? TT_UPPER : TT_EXACT;
  ttStore(hLo, hHi, depth, flag, bestScore, bestMove);
  return bestScore;
}

// ---- ルート探索 ----

// SLICE_MS ごとに yield する。続けるときは next() を呼ぶ。同時に進められる探索は 1 つだけ
export function* searchBestMove(state: BoardState, level: LevelConfig): Steps<SearchResult> {
  const [pLo, pHi, oLo, oHi] = getBitboards(state);
  const { empty } = countDiscs(state);
  const moves = legalMovesList(state);

  if (moves.length < 2) {
    const score = moves.length === 1 ? staticEval(state) : 0;
    return { move: moves[0] ?? -1, score, depth: 0, exact: false, wdl: false, nodes: 0, fromBook: false };
  }

  // 定石ブック参照
  if (level.book > 0) {
    const maxBookPly = level.book === 1 ? 6 : 16;
    const bookMove = probeBook(pLo, pHi, oLo, oHi, maxBookPly, empty);
    if (bookMove >= 0) {
      return { move: bookMove, score: 0, depth: 0, exact: false, wdl: false, nodes: 0, fromBook: true };
    }
  }

  currentGen = (currentGen + 1) & 255;
  if (currentGen === 0) currentGen = 1;
  killer1.fill(-1);
  killer2.fill(-1);
  for (let i = 0; i < 64; i++) historyTbl[i] >>>= 2;

  const start = nowMs();
  const finish = level.timeMs > 0 ? start + level.timeMs : Infinity;
  searchNodes = 0;
  nextCheck = 0;
  searchAborted = false;
  beginSlice();

  const [hLo, hHi] = computeHash(pLo, pHi, oLo, oHi);
  const root = moves.map(sq => ({ sq, score: SQ_ORDER_WEIGHT[sq] as number, child: play(pLo, pHi, oLo, oHi, hLo, hHi, sq) }));
  root.sort((a, b) => b.score - a.score);
  const search = (c: Child, depth: number, alpha: number, beta: number): Steps<number> =>
    negamaxSteps(c.pLo, c.pHi, c.oLo, c.oHi, c.hLo, c.hHi, depth - 1, empty - 1, -beta, -alpha, false, 1);

  // 1. 反復深化。終盤は、完全読みの時間を残す
  const solve = empty <= Math.max(level.exactDepth, level.wdlDepth);
  const midFinish = solve && level.timeMs > 0 ? start + level.timeMs * 0.4 : finish;
  const maxDepth = Math.min(level.midDepth, solve ? Math.max(1, empty - 2) : empty);
  let best = root[0];
  let bestScore = 0;
  let reachedDepth = 0;
  for (let d = 1; d <= maxDepth; d++) {
    // 遅い機械でも、深さ 1 は読み切る
    searchDeadline = d === 1 ? Infinity : midFinish;
    let alpha = -INF;
    let iterBest = root[0];
    for (let i = 0; i < root.length; i++) {
      const c = root[i].child;
      let sc = i === 0 ? INF : -(yield* search(c, d, alpha, alpha + 1));
      if (!searchAborted && sc > alpha) sc = -(yield* search(c, d, alpha, INF));
      if (searchAborted) break;
      root[i].score = sc;
      if (sc > alpha) {
        alpha = sc;
        iterBest = root[i];
      }
    }
    if (searchAborted) break;
    best = iterBest;
    bestScore = alpha;
    reachedDepth = d;
    root.sort((a, b) => (b === best ? 1 : 0) - (a === best ? 1 : 0) || b.score - a.score);
    if (level.timeMs > 0 && nowMs() >= start + (midFinish - start) * 0.75) break;
  }

  // 2. 終盤完全読み。空きが多いうちは、勝敗だけを調べる
  if (solve) {
    const exact = empty <= level.exactDepth;
    const beta = exact ? 65 : 1;
    let alpha = -beta;
    let solved = root[0];
    let solvedScore = -beta; // 負けと分かった手どうしは比べられないので、反復深化の手を残す
    searchAborted = false;
    searchDeadline = finish;
    for (const r of root) {
      const c = r.child;
      const sc = -(yield* solveSteps(c.pLo, c.pHi, c.oLo, c.oHi, c.hLo, c.hHi, empty - 1, -beta, -alpha, false, 1));
      if (searchAborted) break;
      if (sc > solvedScore) {
        solvedScore = sc;
        solved = r;
        if (sc > alpha) alpha = sc;
        if (alpha >= beta) break;
      }
    }
    if (!searchAborted) {
      return {
        move: solved.sq, score: exact ? solvedScore : Math.sign(solvedScore), depth: empty,
        exact, wdl: !exact, nodes: searchNodes, fromBook: false,
      };
    }
  }

  // 3. 弱いレベルは、最善手との差が randomness 以内の手から選ぶ。最善手以外の score は上限なので、読み直す
  if (level.randomness > 0) {
    const floor = bestScore - level.randomness - 1;
    const candidates = [{ sq: best.sq, score: bestScore }];
    searchAborted = false;
    searchDeadline = finish;
    for (const r of root) {
      if (r === best) continue;
      const score = -(yield* search(r.child, reachedDepth, floor, bestScore + 1));
      if (searchAborted) break;
      if (score > floor) candidates.push({ sq: r.sq, score });
    }
    const picked = candidates[(Math.random() * candidates.length) | 0];
    return result(picked.sq, picked.score, reachedDepth);
  }
  return result(best.sq, bestScore, reachedDepth);
}

function result(move: number, score: number, depth: number): SearchResult {
  const wdl = Math.abs(score) >= MATE;
  return { move, score: wdl ? Math.sign(score) : score, depth, exact: false, wdl, nodes: searchNodes, fromBook: false };
}

// 現在の盤面の静的評価（手番側から見た値、UI 表示用）
export function staticEval(state: BoardState): number {
  const [pLo, pHi, oLo, oHi] = getBitboards(state);
  const { empty } = countDiscs(state);
  genMoves(pLo, pHi, oLo, oHi);
  const myMob = popcnt32(_mvLo) + popcnt32(_mvHi);
  genMoves(oLo, oHi, pLo, pHi);
  const opMob = popcnt32(_mvLo) + popcnt32(_mvHi);
  const opCanCorner = popcnt32(_mvLo & CORNER_MASK_LO) + popcnt32(_mvHi & CORNER_MASK_HI);
  return evaluate(pLo, pHi, oLo, oHi, myMob, opMob, opCanCorner, empty);
}
