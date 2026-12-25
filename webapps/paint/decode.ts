import { blank, context, eachTile, type Sheet } from "./picture.ts";

export interface Decoded { sheet: Sheet; scaled: boolean }

const canvas = document.createElement("canvas"); // 作り直さずに使う（理由は picture.ts の spare と同じ）

// 画像でなければ null。over の大きさの絵に左上を合わせて重ねたとき、画素が limit より多ければ、収まるように縮める
export async function decode(data: Blob, limit: number, over = { width: 0, height: 0 }): Promise<Decoded | null> {
  const image = new Image();
  image.src = URL.createObjectURL(data);
  try {
    await image.decode();
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(image.src);
  }
  const { naturalWidth: w, naturalHeight: h } = image;
  const scale = Math.min(1, Math.sqrt(limit / (w * h)), limit / (w * over.height), limit / (over.width * h));
  canvas.width = Math.max(1, Math.floor(w * scale));
  canvas.height = Math.max(1, Math.floor(h * scale));
  const c = context(canvas);
  c.drawImage(image, 0, 0, canvas.width, canvas.height);
  const sheet = blank(canvas.width, canvas.height);
  eachTile(sheet, { x: 0, y: 0, w: sheet.width, h: sheet.height }, (index, left, top, part) => {
    context(sheet.tiles[index]).putImageData(c.getImageData(left, top, part.w, part.h), 0, 0);
  });
  canvas.width = 0;
  return { sheet, scaled: scale < 1 };
}
