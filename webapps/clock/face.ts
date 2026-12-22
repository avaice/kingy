// アナログ時計の文字盤
const SIZE = 160; // style.css の #face

export function draw(canvas: HTMLCanvasElement, now: Date): void {
  const ratio = window.devicePixelRatio || 1;
  const pixels = Math.round(SIZE * ratio);
  if (canvas.width !== pixels) canvas.width = canvas.height = pixels;
  const c = canvas.getContext("2d") as CanvasRenderingContext2D;
  c.setTransform(pixels / SIZE, 0, 0, pixels / SIZE, 0, 0);
  c.clearRect(0, 0, SIZE, SIZE);
  c.translate(SIZE / 2, SIZE / 2);
  c.lineCap = "round";

  c.beginPath();
  c.arc(0, 0, 77, 0, Math.PI * 2);
  c.fillStyle = "#f8fafc";
  c.fill();
  c.lineWidth = 3;
  c.strokeStyle = "#5a6678";
  c.stroke();

  // turn: 12 時から時計回りに何周したか
  const line = (turn: number, from: number, to: number, width: number, color: string): void => {
    const [x, y] = [Math.sin(turn * Math.PI * 2), -Math.cos(turn * Math.PI * 2)];
    c.beginPath();
    c.moveTo(x * from, y * from);
    c.lineTo(x * to, y * to);
    c.lineWidth = width;
    c.strokeStyle = color;
    c.stroke();
  };
  for (let i = 0; i < 60; i++) {
    if (i % 5 === 0) line(i / 60, 63, 70, 2.5, "#222222");
    else line(i / 60, 69, 70, 1, "#8a94a4");
  }
  const minutes = now.getMinutes() + now.getSeconds() / 60;
  line((now.getHours() % 12 + minutes / 60) / 12, -8, 40, 5, "#222222");
  line(minutes / 60, -10, 60, 3.5, "#222222");
  line(now.getSeconds() / 60, -14, 64, 1.5, "#cf3a2b");
  c.beginPath();
  c.arc(0, 0, 3.5, 0, Math.PI * 2);
  c.fillStyle = "#cf3a2b";
  c.fill();
}
