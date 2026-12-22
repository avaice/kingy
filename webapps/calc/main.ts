import { add, CalcError, DIGITS, div, format, group, mul, negate, parse } from "./number.ts";
import type { Failure, Num } from "./number.ts";

declare const kingy: {
  t(key: string): string;
};

type Op = "+" | "-" | "*" | "/";
interface Term { value: Num; op: Op } // 数と、そのあとの演算子

const HISTORY_MAX = 100;
const SIGNS: Record<Op, string> = { "+": "+", "-": "−", "*": "×", "/": "÷" };
const ZERO: Num = parse("0");
const ONE: Num = parse("1");
const HUNDRED: Num = parse("100");

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

function make(cls: string, text: string): HTMLElement {
  const e = document.createElement("div");
  e.className = cls;
  e.textContent = text;
  return e;
}

// ---- 状態 ----
let terms: Term[] = []; // 確定した数と演算子
let typing: string | null = null; // 入力中の数
let value: Num = ZERO; // 入力中でないときに表示する数
let ready = false; // value を次の演算に使う（演算子の直後は false）
let finished = ""; // = を押した直後の、表示する式
let repeat: { op: Op; value: Num } | null = null; // = を続けて押したときに繰り返す演算
let failure: Failure | null = null;

// ---- 計算 ----
function current(): Num {
  return typing === null ? value : parse(typing);
}

function apply(a: Num, op: Op, b: Num): Num {
  if (op === "+") return add(a, b);
  if (op === "-") return add(a, negate(b));
  return op === "*" ? mul(a, b) : div(a, b);
}

// × ÷ を先に計算する。sum は最後の + − より前の合計、product はそのあとの積
function fold(list: Term[]): { sum: Num; join: Op; product: Num; by: Op } {
  let [sum, join, product, by]: [Num, Op, Num, Op] = [ZERO, "+", ONE, "*"];
  for (const term of list) {
    product = apply(product, by, term.value);
    if (term.op === "*" || term.op === "/") {
      by = term.op;
      continue;
    }
    sum = apply(sum, join, product);
    [join, product, by] = [term.op, ONE, "*"];
  }
  return { sum, join, product, by };
}

function total(list: Term[], last: Num): Num {
  const { sum, join, product, by } = fold(list);
  return apply(sum, join, apply(product, by, last));
}

// ---- 表示 ----
function operand(v: Num): string {
  return v.n < 0n ? `(${format(v)})` : format(v);
}

function expression(list: Term[]): string {
  return list.map(term => `${operand(term.value)} ${SIGNS[term.op]} `).join("");
}

function render(): void {
  $("expr-text").textContent = finished || expression(terms);
  $("value").textContent = failure ? kingy.t(failure) : typing === null ? format(value) : group(typing);
  $("value").className = failure ? "error" : "";
}

function addHistory(text: string, result: Num): void {
  const entry = make("entry", "");
  entry.append(make("entry-expr", text), make("entry-value", format(result)));
  entry.addEventListener("click", () => {
    begin();
    typing = null;
    value = result;
    ready = true;
    render();
  });
  const history = $("history");
  history.prepend(entry);
  if (history.childElementCount > HISTORY_MAX) history.lastElementChild?.remove();
  history.scrollTop = 0;
  ($("side-clear") as HTMLElement & { disabled: boolean }).disabled = false;
}

// ---- 操作 ----
function clear(): void {
  terms = [];
  typing = null;
  value = ZERO;
  ready = false;
  finished = "";
  repeat = null;
  failure = null;
}

// 数を入れ始める。計算が終わっていれば新しい式にする
function begin(): void {
  if (finished || failure) clear();
}

function type(key: string): void {
  begin();
  const text = typing ?? "0";
  if (key === ".") {
    typing = text.includes(".") ? text : `${text}.`;
  } else if (text.replace(/\D/g, "").replace(/^0+/, "").length < DIGITS && text.length < DIGITS * 2) {
    typing = text === "0" || text === "-0" ? text.slice(0, -1) + key : text + key;
  }
}

function back(): void {
  if (failure) clear();
  if (typing === null) return;
  typing = typing.slice(0, -1);
  if (typing === "" || typing === "-") typing = "0";
}

function toggleSign(): void {
  if (typing !== null) {
    typing = typing.startsWith("-") ? typing.slice(1) : `-${typing}`;
    return;
  }
  const result = negate(value);
  begin();
  value = result;
  ready = true;
}

// + − のあとは、それまでの合計に対する割合にする（100 + 10% は 110）
function percent(): void {
  const rate = div(current(), HUNDRED);
  begin();
  const op = terms.at(-1)?.op;
  value = op === "+" || op === "-" ? mul(fold(terms).sum, rate) : rate;
  typing = null;
  ready = true;
}

function operate(op: Op): void {
  if (terms.length > 0 && typing === null && !ready) terms[terms.length - 1].op = op;
  else terms.push({ value: current(), op });
  finished = "";
  repeat = null;
  typing = null;
  ready = false;
  const { sum, product } = fold(terms);
  value = op === "+" || op === "-" ? sum : product;
}

function equals(): void {
  let last = current();
  let list = terms;
  if (finished) {
    if (!repeat) return;
    list = [{ value, op: repeat.op }];
    last = repeat.value;
  } else if (terms.length === 0) {
    return;
  } else if (typing === null && !ready) {
    // 演算子で終わる式は、その演算子を除いて計算する
    last = terms[terms.length - 1].value;
    list = terms.slice(0, -1);
  }
  const text = `${expression(list)}${operand(last)} =`;
  finished = text;
  value = total(list, last);
  repeat = list.length > 0 ? { op: list[list.length - 1].op, value: last } : null;
  terms = [];
  typing = null;
  ready = true;
  addHistory(text, value);
}

function press(key: string): void {
  if (failure && !/^([0-9.]|clear|back)$/.test(key)) return;
  try {
    if (/^[0-9.]$/.test(key)) type(key);
    else if (key === "clear") clear();
    else if (key === "back") back();
    else if (key === "negate") toggleSign();
    else if (key === "%") percent();
    else if (key === "=") equals();
    else operate(key as Op);
  } catch (e) {
    if (!(e instanceof CalcError)) throw e;
    failure = e.failure;
  }
  render();
}

// ---- 入力 ----
const KEYS: Record<string, string> = { Enter: "=", Escape: "clear", Delete: "clear", Backspace: "back", F9: "negate" };

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.ctrlKey || e.altKey || e.metaKey || e.key === "Enter" && e.target === $("side-clear")) return;
  const key = KEYS[e.key] ?? e.key;
  if (!/^([0-9.%=+*/-]|clear|back|negate)$/.test(key)) return;
  e.preventDefault();
  press(key);
});

for (const key of Array.from(document.querySelectorAll<HTMLElement>(".key"))) {
  key.addEventListener("click", () => press(key.dataset.key as string));
}

$("side-title").textContent = kingy.t("history");
$("side-clear").textContent = kingy.t("clearHistory");
$("side-clear").addEventListener("click", () => {
  $("history").replaceChildren();
  ($("side-clear") as HTMLElement & { disabled: boolean }).disabled = true;
  $("side-clear").blur(); // 続けて Enter で計算できるようにする
});
render();
