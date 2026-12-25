import {
  applyMove,
  BLACK,
  clearTT,
  countDiscs,
  discAt,
  initialState,
  legalMovesList,
  LEVELS,
  nextTurnState,
  searchBestMove,
  sqName,
  staticEval,
  WHITE,
} from "./engine.ts";
import type { BoardState, Color, LevelConfig, SearchResult } from "./engine.ts";
import { addResult, loadGame, loadSettings, loadStats, saveGame, saveSettings } from "./storage.ts";
import type { PlayerKind } from "./storage.ts";

declare const kingy: {
  t(key: string, vars?: Record<string, string | number>): string;
};

interface HistoryEntry {
  state: BoardState;
  lastMove: number;
  lastPass: Color | 0;
  moveCount: number;
  evalInfo: EvalInfo | null;
}

interface EvalInfo {
  blackScore: number; // 黒視点（中盤は評価値、完全読みは石差、WDLは -1/0/1）
  exact: boolean;
  wdl: boolean;
  fromBook: boolean;
  depth: number;
  nodes: number;
}

interface FlipAnim {
  sq: number;
  fromColor: Color;
  toColor: Color;
  startMs: number;
  durationMs: number;
}

const BOARD_SIZE = 384;
const PAD_LEFT = 20;
const PAD_TOP = 20;
const CELL = 44; // 8 * 44 = 352, 20 + 352 + 12 = 384
const GRID_PX = CELL * 8;
const FLIP_MS = 160;
const PASS_MS = 1200; // パスの表示を読める時間

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

type KSelect = HTMLElement & { value: string };
type KCheckbox = HTMLElement & { checked: boolean };
type KButton = HTMLElement & { disabled: boolean };

// ---- 状態 ----
let state: BoardState = initialState();
let history: HistoryEntry[] = [];
let moveCount = 0;
let lastMove = -1;
let lastPass: Color | 0 = 0;
let gameOver = false;
let thinking = false;
let aiTimer: number | null = null;
let hintMove = -1;
let lastEval: EvalInfo | null = null;
let hoverSq = -1;
let cursorSq = 28;
let cursorVisible = false;
let rated = true; // 終局したら戦績に数える。数えた後と、途中で強さや担当を変えた後は false
let animations: FlipAnim[] = [];
let rafId: number | null = null;

const settings = loadSettings();
let stats = loadStats(settings.level);

function currentKind(): PlayerKind {
  return state.turn === BLACK ? settings.black : settings.white;
}

function isHumanVsAi(): boolean {
  return settings.black !== settings.white;
}

function recordResultIfNeeded(): void {
  if (!rated || !gameOver || !isHumanVsAi()) return;
  rated = false;
  const { black, white } = countDiscs(state);
  const diff = settings.black === "human" ? black - white : white - black;
  addResult(settings.level, diff > 0 ? "w" : diff < 0 ? "l" : "d");
  stats = loadStats(settings.level);
}

function saveCurrentGame(): void {
  // 直前手は、その次の履歴に入っている
  const moves = [...history.slice(1).map(h => h.lastMove), lastMove].filter(sq => sq >= 0);
  saveGame({ moves, rated });
}

// ---- Canvas 描画 ----
const canvas = $("board") as HTMLCanvasElement;
const ctx = canvas.getContext("2d") as CanvasRenderingContext2D;

const DISC_R = CELL * 0.41;
let discImages: Record<Color, HTMLCanvasElement> | null = null;
let emptyCells: { image: ImageData; x: number; y: number }[] = []; // 何もないマスの絵
let drawnCells: string[] = [];                                      // 今、各マスに描いてある内容

// 大きさが変わったら、盤を描き直す
function setupCanvas(): void {
  const dpr = Math.min(2, Math.max(1, window.devicePixelRatio || 1));
  if (discImages !== null && canvas.width === Math.floor(BOARD_SIZE * dpr)) return;
  canvas.width = canvas.height = Math.floor(BOARD_SIZE * dpr);
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  discImages = { [BLACK]: discImage(BLACK, dpr), [WHITE]: discImage(WHITE, dpr) };
  drawEmptyBoard();
  drawnCells = [];
  emptyCells = [];
  for (let sq = 0; sq < 64; sq++) {
    // 罫線の内側。倍率が整数でないときは、にじむ端のピクセルも含める
    const x = Math.floor((PAD_LEFT + (sq & 7) * CELL + 1) * dpr);
    const y = Math.floor((PAD_TOP + (sq >>> 3) * CELL + 1) * dpr);
    const w = Math.floor((PAD_LEFT + (sq & 7) * CELL + CELL) * dpr) - x;
    const h = Math.floor((PAD_TOP + (sq >>> 3) * CELL + CELL) * dpr) - y;
    emptyCells.push({ image: ctx.getImageData(x, y, w, h), x, y });
  }
}

function nowTime(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

const DISC_COLORS = {
  [BLACK]: { light: "#4a515e", body: "#1b1e25", edge: "#07080b", line: "#050608", gloss: 0.8, rim: 0.3 },
  [WHITE]: { light: "#ffffff", body: "#dde2ea", edge: "#a9b3c1", line: "#6e7782", gloss: 1, rim: 0.85 },
};

// 左上から光が当たる、ふくらんだ石
function discImage(color: Color, dpr: number): HTMLCanvasElement {
  const image = document.createElement("canvas");
  image.width = image.height = CELL * dpr;
  const ctx = image.getContext("2d") as CanvasRenderingContext2D;
  const radius = DISC_R;
  const colors = DISC_COLORS[color];
  ctx.scale(dpr, dpr);
  ctx.translate(CELL / 2, CELL / 2);

  const body = ctx.createRadialGradient(-radius * 0.35, -radius * 0.4, 0, -radius * 0.1, -radius * 0.12, radius * 1.15);
  body.addColorStop(0, colors.light);
  body.addColorStop(0.55, colors.body);
  body.addColorStop(1, colors.edge);
  ctx.beginPath();
  ctx.arc(0, 0, radius, 0, Math.PI * 2);
  ctx.fillStyle = body;
  ctx.fill();
  ctx.lineWidth = 1;
  ctx.strokeStyle = colors.line;
  ctx.stroke();

  // 上を光の方向に向ける
  ctx.rotate(-Math.PI / 5);

  // 下のふちの照り返し
  const rim = ctx.createLinearGradient(0, radius * 0.45, 0, radius * 0.9);
  rim.addColorStop(0, "rgba(255,255,255,0)");
  rim.addColorStop(1, `rgba(255,255,255,${colors.rim})`);
  ctx.beginPath();
  ctx.arc(0, 0, radius * 0.88, Math.PI * 0.15, Math.PI * 0.85);
  ctx.strokeStyle = rim;
  ctx.lineWidth = radius * 0.09;
  ctx.stroke();

  // 映り込んだ光
  const gloss = ctx.createLinearGradient(0, -radius * 0.88, 0, -radius * 0.2);
  gloss.addColorStop(0, `rgba(255,255,255,${colors.gloss})`);
  gloss.addColorStop(1, "rgba(255,255,255,0)");
  ctx.beginPath();
  ctx.ellipse(0, -radius * 0.52, radius * 0.6, radius * 0.36, 0, 0, Math.PI * 2);
  ctx.fillStyle = gloss;
  ctx.fill();
  return image;
}

function drawDisc(cx: number, cy: number, color: Color, scaleX: number): void {
  const w = CELL * Math.max(0.06, scaleX);
  if (discImages) ctx.drawImage(discImages[color], cx - w / 2, cy - CELL / 2, w, CELL);
}

function drawEmptyBoard(): void {
  // 外枠（白背景 + 座標ラベル）
  ctx.fillStyle = "#f5f5f5";
  ctx.fillRect(0, 0, BOARD_SIZE, BOARD_SIZE);

  // 盤面の縁
  ctx.fillStyle = "#163f28";
  ctx.fillRect(PAD_LEFT - 2, PAD_TOP - 2, GRID_PX + 4, GRID_PX + 4);

  // 緑の盤面
  ctx.fillStyle = "#1e7145";
  ctx.fillRect(PAD_LEFT, PAD_TOP, GRID_PX, GRID_PX);

  // 罫線
  ctx.strokeStyle = "#144d2f";
  ctx.lineWidth = 1;
  ctx.beginPath();
  for (let i = 0; i <= 8; i++) {
    const x = PAD_LEFT + i * CELL + 0.5;
    const y = PAD_TOP + i * CELL + 0.5;
    ctx.moveTo(x, PAD_TOP);
    ctx.lineTo(x, PAD_TOP + GRID_PX);
    ctx.moveTo(PAD_LEFT, y);
    ctx.lineTo(PAD_LEFT + GRID_PX, y);
  }
  ctx.stroke();

  // 星（4 点）
  ctx.fillStyle = "#124229";
  for (const [sr, sc] of [[2, 2], [2, 6], [6, 2], [6, 6]]) {
    ctx.beginPath();
    ctx.arc(PAD_LEFT + sc * CELL, PAD_TOP + sr * CELL, 2.5, 0, Math.PI * 2);
    ctx.fill();
  }

  // 座標ラベル
  ctx.fillStyle = "#666c78";
  ctx.font = "11px sans-serif";
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  for (let i = 0; i < 8; i++) {
    ctx.fillText(String.fromCharCode(65 + i), PAD_LEFT + i * CELL + CELL / 2, 10);
    ctx.fillText(String(i + 1), 10, PAD_TOP + i * CELL + CELL / 2);
  }
}

interface Cell {
  disc: number;
  scale: number;    // 反転中の石の幅
  marker: boolean;  // 打てる場所
  hover: boolean;
  hint: boolean;
  last: boolean;    // 直前手
  cursor: boolean;
}

function drawCell(sq: number, cell: Cell): void {
  const x = PAD_LEFT + (sq & 7) * CELL;
  const y = PAD_TOP + (sq >>> 3) * CELL;
  const cx = x + CELL / 2;
  const cy = y + CELL / 2;
  const circle = (r: number): void => {
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
  };
  const empty = emptyCells[sq];
  ctx.putImageData(empty.image, empty.x, empty.y);

  if (cell.hover) {
    ctx.fillStyle = "rgba(207, 233, 255, 0.25)";
    ctx.fillRect(x + 1, y + 1, CELL - 1, CELL - 1);
  }
  if (cell.marker) {
    circle(cell.hover ? 6 : 4);
    ctx.fillStyle = state.turn === BLACK ? "rgba(18, 22, 28, 0.45)" : "rgba(255, 255, 255, 0.62)";
    ctx.fill();
  }
  if (cell.hint) {
    ctx.strokeStyle = "#cfe9ff";
    ctx.lineWidth = 2;
    ctx.strokeRect(x + 2.5, y + 2.5, CELL - 5, CELL - 5);
    circle(7);
    ctx.strokeStyle = "#1375bf";
    ctx.stroke();
  }
  if (cell.disc !== 0) drawDisc(cx, cy, cell.disc as Color, cell.scale);
  if (cell.last) {
    circle(3.2);
    ctx.fillStyle = "#1375bf";
    ctx.fill();
    ctx.strokeStyle = "#ffffff";
    ctx.lineWidth = 0.8;
    ctx.stroke();
  }
  if (cell.cursor) {
    ctx.strokeStyle = "#ffffff";
    ctx.lineWidth = 1.5;
    ctx.strokeRect(x + 2, y + 2, CELL - 3, CELL - 3);
  }
}

// 前に描いたときから変わったマスだけを描く
function drawBoard(): void {
  setupCanvas();
  const tNow = nowTime();
  // 完了したアニメーションを除去
  animations = animations.filter(a => tNow - a.startMs < a.durationMs);
  const flips = new Map(animations.map(a => [a.sq, a]));
  const legal = new Set(!gameOver && !thinking && currentKind() === "human" ? legalMovesList(state) : []);

  for (let sq = 0; sq < 64; sq++) {
    const flip = flips.get(sq);
    const p = flip ? Math.max(0, (tNow - flip.startMs) / flip.durationMs) : 1;
    const cell: Cell = {
      disc: flip ? (p < 0.5 ? flip.fromColor : flip.toColor) : discAt(state, sq),
      scale: flip ? Math.abs(1 - p * 2) : 1,
      marker: settings.moves && legal.has(sq),
      hover: sq === hoverSq && legal.has(sq),
      hint: sq === hintMove && !gameOver,
      last: sq === lastMove,
      cursor: cursorVisible && sq === cursorSq && !gameOver,
    };
    const key = [state.turn === BLACK || !cell.marker, ...Object.values(cell)].join();
    if (key === drawnCells[sq]) continue;
    drawnCells[sq] = key;
    drawCell(sq, cell);
  }

  if (animations.length > 0 && rafId === null) {
    rafId = requestAnimationFrame(() => {
      rafId = null;
      drawBoard();
    });
  }
}

function hitTestSquare(clientX: number, clientY: number): number {
  const rect = canvas.getBoundingClientRect();
  const x = clientX - rect.left;
  const y = clientY - rect.top;
  const col = Math.floor((x - PAD_LEFT) / CELL);
  const row = Math.floor((y - PAD_TOP) / CELL);
  if (col < 0 || col > 7 || row < 0 || row > 7) return -1;
  return (row << 3) | col;
}

// ---- UI 更新 ----

function formatScore(blackScore: number): { text: string; fillPct: number } {
  const value = Math.abs(blackScore) / 100;
  const side = blackScore > 0 ? kingy.t("black") : kingy.t("white");
  return {
    text: value < 0.05 ? kingy.t("evalEven") : kingy.t("evalSide", { side, value: value.toFixed(1) }),
    fillPct: Math.max(5, Math.min(95, 50 + (blackScore / 1800) * 45)),
  };
}

function formatEvalText(info: EvalInfo | null): { text: string; detail: string; fillPct: number } {
  if (!info) {
    const raw = state.turn === BLACK ? staticEval(state) : -staticEval(state);
    return { ...formatScore(raw), detail: "" };
  }
  if (info.exact) {
    const side = info.blackScore > 0 ? kingy.t("black") : kingy.t("white");
    const diff = Math.abs(info.blackScore);
    const pct = info.blackScore === 0 ? 50 : Math.max(4, Math.min(96, 50 + info.blackScore * 1.6));
    return {
      text: info.blackScore === 0 ? kingy.t("evalEven") : kingy.t("evalExact", { side, diff }),
      detail: info.nodes > 0 ? kingy.t("evalNodes", { n: info.nodes.toLocaleString() }) : "",
      fillPct: pct,
    };
  }
  if (info.wdl) {
    const side = info.blackScore > 0 ? kingy.t("black") : kingy.t("white");
    return {
      text: info.blackScore === 0 ? kingy.t("evalWdlDraw") : kingy.t("evalWdlWin", { side }),
      detail: info.nodes > 0 ? kingy.t("evalNodes", { n: info.nodes.toLocaleString() }) : "",
      fillPct: info.blackScore > 0 ? 85 : info.blackScore < 0 ? 15 : 50,
    };
  }
  if (info.fromBook) {
    return { text: kingy.t("evalBook"), detail: "", fillPct: 50 };
  }
  return {
    ...formatScore(info.blackScore),
    detail: info.nodes > 0 ? kingy.t("evalNodes", { n: info.nodes.toLocaleString() }) : "",
  };
}

function updateUI(): void {
  const { black, white } = countDiscs(state);
  $("score-black").textContent = String(black);
  $("score-white").textContent = String(white);
  $("box-black").className = !gameOver && state.turn === BLACK ? "score-box active" : "score-box";
  $("box-white").className = !gameOver && state.turn === WHITE ? "score-box active" : "score-box";

  // 状態表示
  let statusText = "";
  if (gameOver) {
    if (black > white) statusText = kingy.t("winBlack", { b: black, w: white });
    else if (white > black) statusText = kingy.t("winWhite", { b: black, w: white });
    else statusText = kingy.t("draw", { b: black, w: white });
  } else if (lastPass === BLACK) {
    statusText = kingy.t("passBlack");
  } else if (lastPass === WHITE) {
    statusText = kingy.t("passWhite");
  } else if (thinking) {
    statusText = kingy.t("thinking");
  } else {
    statusText = state.turn === BLACK ? kingy.t("turnBlack") : kingy.t("turnWhite");
  }
  $("status").textContent = statusText;

  // 手数・直前手・ヒント
  const parts: string[] = [];
  if (moveCount > 0) parts.push(kingy.t("moveCount", { n: moveCount }));
  if (hintMove >= 0 && !gameOver) parts.push(kingy.t("hintMove", { sq: sqName(hintMove) }));
  else if (lastMove >= 0) parts.push(kingy.t("lastMove", { sq: sqName(lastMove) }));
  $("meta").textContent = parts.join(" / ");

  // 評価値表示
  $("eval-box").hidden = !settings.eval;
  if (settings.eval) {
    const ev = formatEvalText(lastEval);
    $("eval-text").textContent = ev.text;
    $("eval-detail").textContent = ev.detail;
    $("eval-fill").style.width = `${ev.fillPct.toFixed(1)}%`;
  }

  // 戦績表示（人対 AI のとき）
  if (isHumanVsAi() && stats.w + stats.l + stats.d > 0) {
    $("record").textContent = kingy.t("record", { w: stats.w, l: stats.l, d: stats.d });
  } else {
    $("record").textContent = "";
  }

  // ボタン活性
  ($("btn-undo") as KButton).disabled = history.length === 0 || thinking;
  ($("btn-hint") as KButton).disabled = gameOver || thinking || currentKind() !== "human";

  drawBoard();
}

// ---- ゲーム進行 ----

function cancelAi(): void {
  if (aiTimer !== null) {
    clearTimeout(aiTimer);
    aiTimer = null;
  }
  thinking = false;
}

function recordEvalFromResult(turn: Color, res: SearchResult): void {
  const sign = turn === BLACK ? 1 : -1;
  lastEval = {
    blackScore: res.score * sign,
    exact: res.exact,
    wdl: res.wdl,
    fromBook: res.fromBook,
    depth: res.depth,
    nodes: res.nodes,
  };
}

function commitMove(sq: number, fromAiResult?: SearchResult): boolean {
  const prevTurn = state.turn;
  const res = applyMove(state, sq);
  if (!res) return false;

  history.push({ state, lastMove, lastPass, moveCount, evalInfo: lastEval });

  // 反転アニメーション登録
  const tStart = nowTime();
  animations = res.flipped.map(fsq => ({
    sq: fsq,
    fromColor: (prevTurn === BLACK ? WHITE : BLACK) as Color,
    toColor: prevTurn,
    startMs: tStart,
    durationMs: FLIP_MS,
  }));

  advance(res.state, sq);

  if (gameOver) {
    const { black, white } = countDiscs(state);
    lastEval = { blackScore: black - white, exact: true, wdl: false, fromBook: false, depth: 0, nodes: fromAiResult?.nodes ?? 0 };
  } else if (fromAiResult) {
    recordEvalFromResult(prevTurn, fromAiResult);
  } else {
    lastEval = null;
  }

  recordResultIfNeeded();
  saveCurrentGame();
  scheduleAi();
  return true;
}

// 石を置いた後の盤 next を、今の局面にする
function advance(next: BoardState, sq: number): void {
  const mover = state.turn;
  const nt = nextTurnState(next);
  state = nt.state;
  lastMove = sq;
  moveCount++;
  hintMove = -1;
  lastPass = nt.passed ? (mover === BLACK ? WHITE : BLACK) : 0;
  gameOver = nt.over;
}

// 画面の処理をはさみながら探索し、終わったら done を呼ぶ。その間の入力は thinking を見て捨てる
function think(level: LevelConfig, done: (result: SearchResult) => void): void {
  const search = searchBestMove(state, level);
  const step = (): void => {
    const next = search.next();
    aiTimer = setTimeout(next.done ? () => {
      aiTimer = null;
      thinking = false;
      done(next.value);
    } : step, 0) as unknown as number;
  };
  step();
}

// 画面を更新し、AI の番なら考え始める
function scheduleAi(): void {
  cancelAi();
  thinking = !gameOver && currentKind() === "ai";
  updateUI();
  if (!thinking) return;
  // 石を返し終わるまで待つ。パスのときは、表示を読めるまで待つ
  aiTimer = setTimeout(() => {
    drawBoard();
    think(LEVELS[settings.level - 1], result => { commitMove(result.move, result); });
  }, lastPass !== 0 ? PASS_MS : FLIP_MS) as unknown as number;
}

function newGame(): void {
  cancelAi();
  clearTT();
  state = initialState();
  history = [];
  moveCount = 0;
  lastMove = -1;
  lastPass = 0;
  gameOver = false;
  hintMove = -1;
  lastEval = null;
  animations = [];
  rated = true;
  cursorSq = 28;
  saveCurrentGame();
  scheduleAi();
}

function undoMove(): void {
  if (history.length === 0 || thinking) return;
  cancelAi();
  hintMove = -1;
  animations = [];

  // 人対 AI のときは、人間の手番まで巻き戻す
  do {
    const prev = history.pop();
    if (!prev) break;
    state = prev.state;
    lastMove = prev.lastMove;
    lastPass = prev.lastPass;
    moveCount = prev.moveCount;
    lastEval = prev.evalInfo;
    gameOver = false;
  } while (history.length > 0 && isHumanVsAi() && currentKind() === "ai");

  saveCurrentGame();
  scheduleAi();
}

function requestHint(): void {
  if (gameOver || thinking || currentKind() !== "human") return;
  const lv = LEVELS[Math.max(settings.level - 1, 2)];
  thinking = true;
  updateUI();
  think({ ...lv, timeMs: Math.min(lv.timeMs, 900) }, result => {
    hintMove = result.move;
    cursorSq = result.move;
    recordEvalFromResult(state.turn, result);
    updateUI();
  });
}

// 前回の対局を打ち直して、続きから始める
function restoreGame(): void {
  const game = loadGame();
  rated = game.rated;
  for (const sq of game.moves) {
    const res = Number.isInteger(sq) && !gameOver ? applyMove(state, sq) : null;
    if (!res) break;
    history.push({ state, lastMove, lastPass, moveCount, evalInfo: null });
    advance(res.state, sq);
  }
  if (gameOver) {
    const { black, white } = countDiscs(state);
    lastEval = { blackScore: black - white, exact: true, wdl: false, fromBook: false, depth: 0, nodes: 0 };
  }
}

// ---- 翻訳・初期化 ----

function applyStrings(): void {
  document.title = kingy.t("title");
  $("name-black").textContent = kingy.t("black");
  $("name-white").textContent = kingy.t("white");
  $("lbl-black").textContent = kingy.t("blackLabel");
  $("lbl-white").textContent = kingy.t("whiteLabel");
  $("lbl-level").textContent = kingy.t("levelLabel");
  $("opt-b-human").textContent = kingy.t("human");
  $("opt-b-ai").textContent = kingy.t("ai");
  $("opt-w-human").textContent = kingy.t("human");
  $("opt-w-ai").textContent = kingy.t("ai");
  $("opt-l1").textContent = kingy.t("level1");
  $("opt-l2").textContent = kingy.t("level2");
  $("opt-l3").textContent = kingy.t("level3");
  $("opt-l4").textContent = kingy.t("level4");
  $("eval-label").textContent = kingy.t("evalLabel");
  $("chk-moves").textContent = kingy.t("showMoves");
  $("chk-eval").textContent = kingy.t("showEval");
  $("btn-undo").textContent = kingy.t("undo");
  $("btn-hint").textContent = kingy.t("hint");
  $("btn-new").textContent = kingy.t("newGame");
}

// ---- イベント ----

canvas.addEventListener("mousemove", (e: MouseEvent) => {
  const sq = hitTestSquare(e.clientX, e.clientY);
  if (sq !== hoverSq) {
    hoverSq = sq;
    drawBoard();
  }
});

canvas.addEventListener("mouseleave", () => {
  if (hoverSq !== -1) {
    hoverSq = -1;
    drawBoard();
  }
});

canvas.addEventListener("click", (e: MouseEvent) => {
  if (gameOver || thinking || currentKind() !== "human") return;
  const sq = hitTestSquare(e.clientX, e.clientY);
  if (sq >= 0) {
    cursorVisible = false;
    cursorSq = sq;
    commitMove(sq);
  }
});

// 担当か強さを変える。途中で変えた対局は、戦績に数えない
function changeRules(change: () => void): void {
  change();
  if (history.some(h => (h.state.turn === BLACK ? settings.black : settings.white) === "human")) rated = false;
  stats = loadStats(settings.level);
  saveSettings(settings);
  saveCurrentGame();
  hintMove = -1;
  scheduleAi();
}

function onSelect(id: string, change: (value: string) => void): void {
  const select = $(id) as KSelect;
  let stepping = false; // 閉じたまま矢印キーで選んでいる
  select.addEventListener("mousedown", () => { stepping = false; });
  select.addEventListener("keydown", (e: KeyboardEvent) => {
    stepping = ["ArrowUp", "ArrowDown", "Home", "End"].includes(e.key);
  });
  select.addEventListener("change", () => {
    changeRules(() => change(select.value));
    if (!stepping) canvas.focus();
  });
}

onSelect("sel-black", value => { settings.black = value === "ai" ? "ai" : "human"; });
onSelect("sel-white", value => { settings.white = value === "ai" ? "ai" : "human"; });
onSelect("sel-level", value => { settings.level = Number(value); });

$("chk-moves").addEventListener("change", () => {
  settings.moves = ($("chk-moves") as KCheckbox).checked;
  saveSettings(settings);
  drawBoard();
});

$("chk-eval").addEventListener("change", () => {
  settings.eval = ($("chk-eval") as KCheckbox).checked;
  saveSettings(settings);
  updateUI();
});

$("btn-undo").addEventListener("click", () => {
  undoMove();
  canvas.focus();
});

$("btn-hint").addEventListener("click", () => {
  requestHint();
  canvas.focus();
});

$("btn-new").addEventListener("click", () => {
  newGame();
  canvas.focus();
});

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z") {
    e.preventDefault();
    undoMove();
    return;
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "n") {
    e.preventDefault();
    newGame();
    return;
  }
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  if (e.key === "Escape") {
    canvas.focus();
    return;
  }
  if (e.target !== canvas && e.target !== document.body && e.target !== document.documentElement) return;

  if (e.key === "ArrowLeft") {
    e.preventDefault();
    cursorVisible = true;
    if ((cursorSq & 7) > 0) cursorSq -= 1;
    drawBoard();
  } else if (e.key === "ArrowRight") {
    e.preventDefault();
    cursorVisible = true;
    if ((cursorSq & 7) < 7) cursorSq += 1;
    drawBoard();
  } else if (e.key === "ArrowUp") {
    e.preventDefault();
    cursorVisible = true;
    if ((cursorSq >>> 3) > 0) cursorSq -= 8;
    drawBoard();
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    cursorVisible = true;
    if ((cursorSq >>> 3) < 7) cursorSq += 8;
    drawBoard();
  } else if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    if (!gameOver && !thinking && currentKind() === "human") {
      commitMove(cursorSq);
    }
  } else if (e.key.toLowerCase() === "u") {
    e.preventDefault();
    undoMove();
  } else if (e.key.toLowerCase() === "h") {
    e.preventDefault();
    requestHint();
  }
});

applyStrings();
($("sel-black") as KSelect).value = settings.black;
($("sel-white") as KSelect).value = settings.white;
($("sel-level") as KSelect).value = String(settings.level);
($("chk-moves") as KCheckbox).checked = settings.moves;
($("chk-eval") as KCheckbox).checked = settings.eval;
restoreGame();
scheduleAi();
canvas.focus();
