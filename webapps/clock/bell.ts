// アラームの音。止めるまで繰り返す
declare const kingy: {
  audio: {
    open(path: string): string | null;
    play(): void;
    pause(): void;
    state(): { playing: boolean } | null;
  };
};

const SOUND = "system/media/alarm.wav"; // tools/bake_alarm.py で作ったもの
const LIMIT = 5 * 60 * 1000; // 止められなくても、鳴らすのをやめるまでの時間
let timer = 0;

export function start(): void {
  stop();
  if (kingy.audio.open(SOUND) !== null) return; // 音を出せなければ、画面だけで知らせる
  const end = performance.now() + LIMIT;
  kingy.audio.play();
  timer = setInterval(() => {
    if (performance.now() >= end) stop();
    else if (!kingy.audio.state()?.playing) kingy.audio.play();
  }, 50);
}

export function stop(): void {
  if (timer === 0) return;
  clearInterval(timer);
  timer = 0;
  kingy.audio.pause();
}
