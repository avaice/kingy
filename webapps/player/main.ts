import { type Channel, createView, SIZE } from "./midi.ts";

type Vars = Record<string, string | number>;
interface Slider extends HTMLElement { value: number; max: number; disabled: boolean }
interface State {
  position: number; length: number; playing: boolean; seeking: boolean; failed: boolean;
  frame: number; kind: "wav" | "mp3" | "aac" | "alac" | "midi";
}

declare const kingy: {
  t(key: string, vars?: Vars): string;
  argument: string | null;
  audio: {
    open(path: string): string | null;
    play(): void;
    pause(): void;
    seek(seconds: number): void;
    state(): State | null;
    channels(): Channel[] | null;
    volume(): { value: number; max: number };
    setVolume(value: number): void;
  };
};

const t = (key: string, vars?: Vars): string => kingy.t(key, vars);
const audio = kingy.audio;
const SKIP = 5;   // ← → で動く秒数
const STEPS = 10; // シークバーの 1 秒あたりの目盛り
const BAR = 80;   // シークバー・ボタン・ステータスバーの高さ（style.css の #bottom）
const MARGIN = 4; // MIDI の画面のまわり（style.css の #screen）

function $(id: string): HTMLElement {
  return document.getElementById(id) as HTMLElement;
}

const seek = $("seek") as Slider;
const volume = $("volume") as Slider;
let state: State | null = null;

// ウィンドウの中身を width × height にする
function resize(width: number, height: number): void {
  window.resizeTo(width + window.outerWidth - window.innerWidth, height + window.outerHeight - window.innerHeight);
}

function time(seconds: number): string {
  const s = Math.floor(seconds);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

function text(id: string, value: string): void {
  const e = $(id);
  if (e.textContent !== value) e.textContent = value;
}

function enable(id: string, on: boolean): void {
  $(id).classList.toggle("off", !on);
}

function render(): void {
  state = audio.state();
  if (state === null) return;
  const s = state;
  const max = Math.round(s.length * STEPS);
  if (seek.max !== max) seek.max = max;
  const value = Math.round(s.position * STEPS);
  if (seek.value !== value) seek.value = value;
  seek.disabled = false;
  const ended = !s.playing && s.position >= s.length;
  $("status").classList.toggle("error", s.failed);
  text("s-state", s.failed ? t("read") : s.seeking ? t("seeking") : s.playing ? t("playing") : s.position > 0 && !ended ? t("paused") : t("stopped"));
  text("s-time", `${time(s.position)} / ${time(s.length)}`);
  enable("play", !s.playing);
  enable("pause", s.playing);
  enable("stop", s.playing || s.position > 0);
  enable("rewind", true);
  enable("forward", true);
}

function load(path: string): void {
  const error = audio.open(path);
  if (error !== null) {
    $("status").classList.add("error");
    text("s-state", t(error));
    return;
  }
  state = audio.state();
  if (state?.kind === "midi") {
    $("app").classList.add("midi");
    resize(SIZE.width + 2 * MARGIN, MARGIN + SIZE.height + BAR);
    showMidi();
  }
  audio.play();
  render();
  setInterval(render, 200);
}

// MIDI のチャンネルの様子を、変わったときに描く
function showMidi(): void {
  const canvas = $("midi") as HTMLCanvasElement;
  const view = createView(canvas);
  let frame = -1;
  // 画面の枠いっぱいにする
  const fit = (): void => {
    canvas.style.width = `${$("screen").clientWidth}px`;
    canvas.style.height = `${$("screen").clientHeight}px`;
    view.resize();
    frame = -1;
  };
  fit();
  window.addEventListener("resize", fit);
  setInterval(() => {
    const s = audio.state();
    if (s === null || s.frame === frame) return;
    frame = s.frame;
    const channels = audio.channels();
    if (channels !== null) view.draw(channels);
  }, 50);
}

function jump(seconds: number): void {
  if (state === null) return;
  audio.seek(Math.max(0, Math.min(state.length, seconds)));
  render();
}

function toggle(): void {
  if (state === null) return;
  if (state.playing) audio.pause();
  else audio.play();
  render();
}

const actions: Record<string, () => void> = {
  play: () => { audio.play(); render(); },
  pause: () => { audio.pause(); render(); },
  stop: () => { audio.pause(); jump(0); },
  rewind: () => state && jump(state.position - SKIP),
  forward: () => state && jump(state.position + SKIP),
};
for (const [id, run] of Object.entries(actions)) {
  $(id).addEventListener("click", () => {
    if (state !== null && !$(id).classList.contains("off")) run();
  });
}

seek.addEventListener("input", () => jump(seek.value / STEPS));
volume.addEventListener("input", () => audio.setVolume(volume.value));

document.addEventListener("keydown", (e: KeyboardEvent) => {
  if (e.altKey) return;
  if (e.key === " " || e.key === "Space") toggle();
  else if (e.key === "ArrowLeft") actions.rewind();
  else if (e.key === "ArrowRight") actions.forward();
  else return;
  e.preventDefault();
});

resize(360, BAR);

const level = audio.volume();
volume.max = level.max;
volume.value = level.value;

const path = kingy.argument;
if (path !== null) {
  $("s-name").textContent = path.slice(path.lastIndexOf("/") + 1);
  text("s-state", t("loading"));
  setTimeout(() => load(path), 30);
}
