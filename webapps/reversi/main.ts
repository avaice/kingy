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
import type { BoardState, Color, SearchResult } from "./engine.ts";

declare const kingy: {
  t(key: string, vars?: Record<string, string | number>): string;
};

type PlayerKind = "human" | "ai";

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

interface Stats {
  w: number;
  l: number;
  d: number;
}

const BOARD_SIZE = 384;
const PAD_LEFT = 20;
const PAD_TOP = 20;
const CELL = 44; // 8 * 44 = 352, 20 + 352 + 12 = 384
const GRID_PX = CELL * 8;
const STATS_KEY = "kingy.reversi.stats.v1";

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
let recordedCurrentGame = false;
let animations: FlipAnim[] = [];
let rafId: number | null = null;

// 設定
let blackPlayer: PlayerKind = "human";
let whitePlayer: PlayerKind = "ai";
let levelIdx = 3; // 0..3 (最強 = 3)
let showMoves = true;
let showEval = true;

// 戦績（難易度ごと）
let stats: Record<string, Stats> = loadStats();

function loadStats(): Record<string, Stats> {
  try {
    const raw = localStorage.getItem(STATS_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object") return parsed as Record<string, Stats>;
    }
  } catch { /* ignore */ }
  return {};
}

function saveStats(): void {
  try {
    localStorage.setItem(STATS_KEY, JSON.stringify(stats));
  } catch { /* ignore */ }
}

function getLevelStats(lv: number): Stats {
  const k = String(lv);
  if (!stats[k]) stats[k] = { w: 0, l: 0, d: 0 };
  return stats[k];
}

function currentKind(): PlayerKind {
  return state.turn === BLACK ? blackPlayer : whitePlayer;
}

function isHumanVsAi(): boolean {
  return (blackPlayer === "human" && whitePlayer === "ai") || (blackPlayer === "ai" && whitePlayer === "human");
}

function recordResultIfNeeded(): void {
  if (recordedCurrentGame || !gameOver || !isHumanVsAi()) return;
  recordedCurrentGame = true;
  const { black, white } = countDiscs(state);
  const humanColor = blackPlayer === "human" ? BLACK : WHITE;
  const diff = humanColor === BLACK ? black - white : white - black;
  const st = getLevelStats(levelIdx + 1);
  if (diff > 0) st.w++;
  else if (diff < 0) st.l++;
  else st.d++;
  saveStats();
}

// ---- Canvas 描画 ----
const canvas = $("board") as HTMLCanvasElement;
const ctx = canvas.getContext("2d") as CanvasRenderingContext2D;

function setupCanvasDpr(): void {
  const dpr = Math.min(2, Math.max(1, window.devicePixelRatio || 1));
  if (canvas.width !== BOARD_SIZE * dpr || canvas.height !== BOARD_SIZE * dpr) {
    canvas.width = BOARD_SIZE * dpr;
    canvas.height = BOARD_SIZE * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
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
function drawDisc(cx: number, cy: number, radius: number, color: Color, scaleX: number): void {
  const colors = DISC_COLORS[color];
  ctx.save();
  ctx.translate(cx, cy);
  ctx.scale(Math.max(0.06, scaleX), 1);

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
  ctx.restore();
}

function drawBoard(): void {
  setupCanvasDpr();
  const tNow = nowTime();
  // 完了したアニメーションを除去
  animations = animations.filter(a => tNow - a.startMs < a.durationMs);
  const animMap = new Map<number, FlipAnim>();
  for (const a of animations) animMap.set(a.sq, a);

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

  const legal = !gameOver && !thinking && currentKind() === "human" ? legalMovesList(state) : [];
  const legalSet = new Set(legal);

  // ホバー強調
  if (hoverSq >= 0 && legalSet.has(hoverSq)) {
    const r = hoverSq >>> 3;
    const c = hoverSq & 7;
    ctx.fillStyle = "rgba(207, 233, 255, 0.25)";
    ctx.fillRect(PAD_LEFT + c * CELL + 1, PAD_TOP + r * CELL + 1, CELL - 1, CELL - 1);
  }

  // 合法手マーカー
  if (showMoves && legal.length > 0) {
    for (const sq of legal) {
      const r = sq >>> 3;
      const c = sq & 7;
      const cx = PAD_LEFT + c * CELL + CELL / 2;
      const cy = PAD_TOP + r * CELL + CELL / 2;
      ctx.beginPath();
      ctx.arc(cx, cy, sq === hoverSq ? 6 : 4, 0, Math.PI * 2);
      ctx.fillStyle = state.turn === BLACK ? "rgba(18, 22, 28, 0.45)" : "rgba(255, 255, 255, 0.62)";
      ctx.fill();
    }
  }

  // ヒント強調
  if (hintMove >= 0 && !gameOver) {
    const r = hintMove >>> 3;
    const c = hintMove & 7;
    const x = PAD_LEFT + c * CELL + 2.5;
    const y = PAD_TOP + r * CELL + 2.5;
    ctx.strokeStyle = "#cfe9ff";
    ctx.lineWidth = 2;
    ctx.strokeRect(x, y, CELL - 5, CELL - 5);
    ctx.beginPath();
    ctx.arc(PAD_LEFT + c * CELL + CELL / 2, PAD_TOP + r * CELL + CELL / 2, 7, 0, Math.PI * 2);
    ctx.strokeStyle = "#1375bf";
    ctx.lineWidth = 2;
    ctx.stroke();
  }

  // 石の描画
  const discR = CELL * 0.41;
  for (let sq = 0; sq < 64; sq++) {
    const d = discAt(state, sq);
    if (d === 0) continue;
    const r = sq >>> 3;
    const c = sq & 7;
    const cx = PAD_LEFT + c * CELL + CELL / 2;
    const cy = PAD_TOP + r * CELL + CELL / 2;
    const anim = animMap.get(sq);
    if (anim) {
      const p = Math.min(1, Math.max(0, (tNow - anim.startMs) / anim.durationMs));
      if (p < 0.5) {
        drawDisc(cx, cy, discR, anim.fromColor, 1 - p * 2);
      } else {
        drawDisc(cx, cy, discR, anim.toColor, (p - 0.5) * 2);
      }
    } else {
      drawDisc(cx, cy, discR, d as Color, 1);
    }

    // 直前手マーク
    if (sq === lastMove) {
      ctx.beginPath();
      ctx.arc(cx, cy, 3.2, 0, Math.PI * 2);
      ctx.fillStyle = "#1375bf";
      ctx.fill();
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 0.8;
      ctx.stroke();
    }
  }

  // キーボードカーソル
  if (cursorVisible && cursorSq >= 0 && !gameOver) {
    const r = cursorSq >>> 3;
    const c = cursorSq & 7;
    ctx.strokeStyle = "#ffffff";
    ctx.lineWidth = 1.5;
    ctx.strokeRect(PAD_LEFT + c * CELL + 1.5, PAD_TOP + r * CELL + 1.5, CELL - 3, CELL - 3);
  }

  if (animations.length > 0) {
    if (rafId === null) {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        drawBoard();
      });
    }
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

function formatEvalText(info: EvalInfo | null): { text: string; detail: string; fillPct: number } {
  if (!info) {
    const raw = state.turn === BLACK ? staticEval(state) : -staticEval(state);
    const pawns = raw / 100;
    const sign = pawns > 0.05 ? "+" : "";
    const pct = Math.max(5, Math.min(95, 50 + (raw / 1800) * 45));
    return {
      text: Math.abs(pawns) < 0.05 ? kingy.t("evalEven") : `${sign}${pawns.toFixed(1)}`,
      detail: "",
      fillPct: pct,
    };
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
  const pawns = info.blackScore / 100;
  const sign = pawns > 0.05 ? "+" : "";
  const pct = Math.max(5, Math.min(95, 50 + (info.blackScore / 1800) * 45));
  return {
    text: Math.abs(pawns) < 0.05 ? kingy.t("evalEven") : `${sign}${pawns.toFixed(1)}`,
    detail: info.nodes > 0 ? kingy.t("evalNodes", { n: info.nodes.toLocaleString() }) : "",
    fillPct: pct,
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
  } else if (thinking) {
    statusText = kingy.t("thinking");
  } else if (lastPass === BLACK) {
    statusText = kingy.t("passBlack");
  } else if (lastPass === WHITE) {
    statusText = kingy.t("passWhite");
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
  $("eval-box").hidden = !showEval;
  if (showEval) {
    const ev = formatEvalText(lastEval);
    $("eval-text").textContent = ev.text;
    $("eval-detail").textContent = ev.detail;
    $("eval-fill").style.width = `${ev.fillPct.toFixed(1)}%`;
  }

  // 戦績表示（人対 AI のとき）
  const st = getLevelStats(levelIdx + 1);
  if (isHumanVsAi() && (st.w + st.l + st.d > 0)) {
    $("record").textContent = kingy.t("record", { w: st.w, l: st.l, d: st.d });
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
    durationMs: 160,
  }));

  const nt = nextTurnState(res.state);
  state = nt.state;
  lastMove = sq;
  moveCount++;
  hintMove = -1;
  lastPass = nt.passed ? (prevTurn === BLACK ? WHITE : BLACK) : 0;
  gameOver = nt.over;

  if (fromAiResult) {
    recordEvalFromResult(prevTurn, fromAiResult);
  } else if (gameOver) {
    const { black, white } = countDiscs(state);
    lastEval = { blackScore: black - white, exact: true, wdl: false, fromBook: false, depth: 0, nodes: 0 };
  } else {
    lastEval = null;
  }

  if (gameOver) recordResultIfNeeded();
  updateUI();
  scheduleAiIfNeeded();
  return true;
}

function scheduleAiIfNeeded(): void {
  cancelAi();
  if (gameOver || currentKind() !== "ai") return;
  thinking = true;
  updateUI();
  aiTimer = setTimeout(() => {
    aiTimer = null;
    if (gameOver || currentKind() !== "ai") {
      thinking = false;
      updateUI();
      return;
    }
    const lv = LEVELS[levelIdx];
    const result = searchBestMove(state, lv);
    thinking = false;
    if (result.move >= 0) {
      commitMove(result.move, result);
    } else {
      const nt = nextTurnState(state);
      state = nt.state;
      gameOver = nt.over;
      if (gameOver) recordResultIfNeeded();
      updateUI();
    }
  }, 24) as unknown as number;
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
  recordedCurrentGame = false;
  cursorSq = 28;
  updateUI();
  scheduleAiIfNeeded();
}

function undoMove(): void {
  if (history.length === 0 || thinking) return;
  cancelAi();
  hintMove = -1;
  animations = [];
  recordedCurrentGame = false;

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

  updateUI();
  scheduleAiIfNeeded();
}

function requestHint(): void {
  if (gameOver || thinking || currentKind() !== "human") return;
  const lv = LEVELS[Math.max(levelIdx, 2)];
  const result = searchBestMove(state, { ...lv, timeMs: Math.min(lv.timeMs, 900) });
  if (result.move >= 0) {
    hintMove = result.move;
    cursorSq = result.move;
    recordEvalFromResult(state.turn, result);
    updateUI();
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

$("sel-black").addEventListener("change", () => {
  blackPlayer = ($("sel-black") as KSelect).value === "ai" ? "ai" : "human";
  updateUI();
  scheduleAiIfNeeded();
});

$("sel-white").addEventListener("change", () => {
  whitePlayer = ($("sel-white") as KSelect).value === "ai" ? "ai" : "human";
  updateUI();
  scheduleAiIfNeeded();
});

$("sel-level").addEventListener("change", () => {
  const n = Number(($("sel-level") as KSelect).value);
  levelIdx = Math.max(0, Math.min(LEVELS.length - 1, (isNaN(n) ? 4 : n) - 1));
  updateUI();
});

$("chk-moves").addEventListener("change", () => {
  showMoves = ($("chk-moves") as KCheckbox).checked;
  drawBoard();
});

$("chk-eval").addEventListener("change", () => {
  showEval = ($("chk-eval") as KCheckbox).checked;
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

$("btn-new").addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    newGame();
    canvas.focus();
  }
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
  } else if (e.key.toLowerCase() === "n") {
    e.preventDefault();
    newGame();
  }
});

applyStrings();
updateUI();
scheduleAiIfNeeded();
