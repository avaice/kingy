// プリンターに、できることを聞き、印刷を頼む
import { Cancelled, Canceller, post, type Address } from "./http.ts";
import * as ipp from "./ipp.ts";
import type { Book } from "./pages.ts";
import { Encoder, header, start, toGray, turn, type Back, type Format, type Kind, type Side } from "./raster.ts";

export interface Printer extends Address { name: string }
export interface Media { name: string; width: number; height: number } // 1/100 mm

export interface Abilities {
  name: string;
  pdf: boolean;
  ranges: boolean; // PDF の一部のページだけを頼める
  raster: Kind | null;
  dpi: number;
  tellsDpi: boolean; // 解像度を、仕事の設定でも伝えられる
  back: Back;
  colors: boolean; // カラーで送れる
  grays: boolean; // 白黒で送れる
  color: boolean; // カラーで印刷できる
  modes: string[];
  scalings: string[];
  sides: Side[];
  copies: number;
  media: Media[];
  defaultMedia: string;
  margin: number; // 1/100 mm
  state: number;
  reasons: string[];
}

export interface Settings {
  title: string;
  media: Media;
  copies: number;
  gray: boolean;
  side: Side;
}

export interface Job { id: number; state: number; reasons: string[]; printer: string[] }

export class IppError extends Error {
  status: number;
  constructor(status: number) {
    super("ipp");
    this.status = status;
  }
}

declare const kingy: {
  readBytes(path: string, offset: number, length: number): Uint8Array | null;
  size(path: string): number | null;
};

const PORT = 631;
const PATH = "/ipp/print";
const DPI = 300;
const MARGIN = 423; // 印刷できない縁が分からないとき（1/100 mm）
const BAND = 6_000_000; // 一度に描く画素数
const PART = 1 << 18;
const MAX_NAME = 255;
const SIDES: Side[] = ["one-sided", "two-sided-long-edge", "two-sided-short-edge"];
const BACKS: Record<string, Back> = { DM1: "normal", DM2: "flipped", DM3: "rotated", DM4: "manual-tumble" };
const WANTED = [
  "printer-make-and-model", "printer-info", "printer-state", "printer-state-reasons", "document-format-supported",
  "pwg-raster-document-resolution-supported", "pwg-raster-document-sheet-back", "pwg-raster-document-type-supported", "urf-supported",
  "color-supported", "print-color-mode-supported", "sides-supported", "copies-supported", "page-ranges-supported", "printer-resolution-supported",
  "media-supported", "media-default", "media-left-margin-supported", "media-right-margin-supported", "media-top-margin-supported", "media-bottom-margin-supported",
  "print-scaling-supported",
];

const address = (to: Address): string => `${to.tls ? "ipps" : "ipp"}://${to.host}:${to.port}${to.path}`;

// 名前（IPP の name）は 255 バイトまで。文字の途中では切らない
function clip(text: string): string {
  let out = "";
  let size = 0;
  for (const letter of text) {
    size += new TextEncoder().encode(letter).length;
    if (size > MAX_NAME) break;
    out += letter;
  }
  return out;
}

// 入力されたアドレス。ipp://・http:// などは付けなくてよい
export interface Typed { host: string; port: number; path: string; secure: boolean }

export function parseAddress(text: string): Typed | null {
  const found = /^(?:(?:ipps?|https?):\/\/)?([A-Za-z0-9.-]+)(?::(\d{1,5}))?(\/\S*)?$/.exec(text.trim());
  if (!found) return null;
  const port = found[2] === undefined ? PORT : Number(found[2]);
  if (port < 1 || port > 65535) return null;
  return { host: found[1], port, path: found[3] === undefined || found[3] === "/" ? PATH : found[3], secure: /^(?:ipps|https):/i.test(text.trim()) };
}

// 見つけたプリンターの、入力欄に入れるアドレス
export function showAddress(address: string, port: number, path: string | undefined): string {
  const rest = path === undefined || `/${path}` === PATH ? "" : `/${path}`;
  return `${address}${port === PORT && rest === "" ? "" : `:${port}`}${rest}`;
}

async function send(to: Address, head: Uint8Array, body: AsyncIterable<Uint8Array> | null = null, canceller = new Canceller()): Promise<ipp.Reply> {
  const got = ipp.read(await post(to, head, body, canceller));
  if (got === null) throw new IppError(0);
  if (got.status >= 0x100) throw new IppError(got.status);
  return got;
}

const strings = (got: ipp.Reply, key: string): string[] => (got.attributes.get(key) ?? []).filter((value: ipp.Parsed): value is string => typeof value === "string");
const numbers = (got: ipp.Reply, key: string): number[] => (got.attributes.get(key) ?? []).filter((value: ipp.Parsed): value is number => typeof value === "number");

// 用紙の名前（iso_a4_210x297mm など。PWG 5101.1）から大きさを読む
export function parseMedia(name: string): Media | null {
  const found = /_(\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)(mm|in)$/.exec(name);
  if (!found || /^custom_(min|max)/.test(name)) return null;
  const unit = found[3] === "mm" ? 100 : 2540;
  return { name, width: Math.round(Number(found[1]) * unit), height: Math.round(Number(found[2]) * unit) };
}

function chooseDpi(list: number[]): number {
  const over = list.filter((dpi: number): boolean => dpi >= DPI);
  return over.length > 0 ? Math.min(...over) : Math.max(0, ...list);
}

export async function abilities(to: Address): Promise<Abilities> {
  const [first, ...rest] = WANTED.map(ipp.keyword);
  const got = await send(to, ipp.request(ipp.Operation.printer, address(to), [["requested-attributes", first, ...rest]]));
  const formats = strings(got, "document-format-supported");
  const urf = strings(got, "urf-supported");
  let raster: Kind | null = null;
  let dpi = 0;
  let back: Back = "normal";
  let types: string[] = [];
  if (formats.includes("image/pwg-raster")) {
    const list = (got.attributes.get("pwg-raster-document-resolution-supported") ?? []).filter((value: ipp.Parsed): value is number[] => Array.isArray(value) && value[0] === value[1]);
    dpi = chooseDpi(list.map((value: number[]): number => value[0]));
    types = strings(got, "pwg-raster-document-type-supported").map(type => type.replace("srgb_8", "color").replace("sgray_8", "gray"));
    const sheet = strings(got, "pwg-raster-document-sheet-back")[0];
    back = Object.values(BACKS).find((value: Back): boolean => value === sheet) ?? "normal";
    if (dpi > 0) raster = "pwg";
  }
  if (raster === null && formats.includes("image/urf")) {
    dpi = chooseDpi((urf.find(item => /^RS\d/.test(item)) ?? "").slice(2).split("-").map(Number));
    types = urf.map(item => item.replace("SRGB24", "color").replace("W8", "gray"));
    back = BACKS[urf.find(item => item in BACKS) ?? "DM1"];
    if (dpi > 0) raster = "urf";
  }
  const [colors, grays] = [types.includes("color"), types.includes("gray")];
  if (!colors && !grays) raster = null;
  const sides = strings(got, "sides-supported");
  const copies = got.attributes.get("copies-supported")?.[0];
  const margins = ["left", "right", "top", "bottom"].map(side => {
    const list = numbers(got, `media-${side}-margin-supported`);
    if (list.length === 0) return MARGIN;
    const real = list.filter((value: number): boolean => value > 0); // 0 は、縁なしの印刷
    return real.length > 0 ? Math.min(...real) : 0;
  });
  return {
    name: strings(got, "printer-make-and-model")[0] || strings(got, "printer-info")[0] || to.host,
    pdf: formats.includes("application/pdf"),
    ranges: got.attributes.get("page-ranges-supported")?.[0] === true,
    raster, dpi, back,
    tellsDpi: (got.attributes.get("printer-resolution-supported") ?? []).some((value: ipp.Parsed): boolean => Array.isArray(value) && value[0] === dpi && value[1] === dpi),
    colors, grays,
    color: got.attributes.get("color-supported")?.[0] === true,
    modes: strings(got, "print-color-mode-supported"),
    scalings: strings(got, "print-scaling-supported"),
    sides: SIDES.filter((side: Side): boolean => side === "one-sided" || sides.includes(side)),
    copies: Array.isArray(copies) ? copies[1] : 1,
    media: strings(got, "media-supported").map(parseMedia).filter((media: Media | null): media is Media => media !== null),
    defaultMedia: strings(got, "media-default")[0] ?? "",
    margin: Math.max(...margins),
    state: numbers(got, "printer-state")[0] ?? 0,
    reasons: strings(got, "printer-state-reasons"),
  };
}

function common(settings: Settings, able: Abilities, copies: number): ipp.Attributes {
  const job: ipp.Attributes = [["media", ipp.keyword(settings.media.name)]];
  if (able.copies > 1) job.push(["copies", ipp.integer(copies)]);
  if (able.sides.length > 1) job.push(["sides", ipp.keyword(settings.side)]);
  const mode = settings.gray ? "monochrome" : "color";
  if (able.modes.includes(mode)) job.push(["print-color-mode", ipp.keyword(mode)]);
  return job;
}

async function print(to: Address, format: string, settings: Settings, job: ipp.Attributes, body: AsyncIterable<Uint8Array>, canceller: Canceller): Promise<Job> {
  const about: ipp.Attributes = [["requesting-user-name", ipp.name("Kingy")], ["job-name", ipp.name(clip(settings.title))], ["document-format", ipp.mimeType(format)]];
  return jobOf(await send(to, ipp.request(ipp.Operation.print, address(to), about, job), body, canceller));
}

function jobOf(got: ipp.Reply): Job {
  return { id: numbers(got, "job-id")[0] ?? 0, state: numbers(got, "job-state")[0] ?? 0, reasons: strings(got, "job-state-reasons"), printer: strings(got, "printer-state-reasons") };
}

// ranges は、印刷するページ（1 から。[最初, 最後]）。null ならすべて。actual なら、余白に合わせて縮めないように頼む
export function printPdf(to: Address, able: Abilities, settings: Settings, path: string, ranges: [number, number][] | null, actual: boolean, canceller: Canceller): Promise<Job> {
  const job = common(settings, able, settings.copies);
  if (actual && able.scalings.includes("none")) job.push(["print-scaling", ipp.keyword("none")]);
  if (ranges !== null) {
    const [first, ...rest] = ranges.map(([from, last]) => ipp.range(from, last));
    job.push(["page-ranges", first, ...rest]);
  }
  async function* body(): AsyncGenerator<Uint8Array> {
    const size = kingy.size(path) ?? 0;
    for (let at = 0; at < size; at += PART) {
      const part = kingy.readBytes(path, at, PART);
      if (part === null) throw new Error("read");
      yield part;
    }
  }
  return print(to, "application/pdf", settings, job, body(), canceller);
}

// 画素にして送る。progress には、何枚目を送っているか（1 から）と全体を渡す
export function printPages(to: Address, able: Abilities, settings: Settings, book: Book, pages: number[], paper: { width: number; height: number }, canceller: Canceller, progress: (sheet: number, all: number) => void): Promise<Job> {
  const once = settings.copies === 1 || settings.copies <= able.copies; // 部数をプリンターに任せる
  let order: (number | null)[] = pages.slice();
  if (!once) {
    if (settings.side !== "one-sided" && order.length % 2 === 1) order.push(null); // 次の部は表から始める
    order = Array.from({ length: settings.copies }, () => order).flat();
  }
  const kind = able.raster as Kind;
  const { media } = settings;
  const format: Format = {
    kind, width: paper.width, height: paper.height, dpi: able.dpi,
    gray: settings.gray ? able.grays : !able.colors, side: settings.side, back: able.back,
    media: media.name, points: [Math.round((media.width * 72) / 2540), Math.round((media.height * 72) / 2540)], pages: order.length,
  };
  async function* body(): AsyncGenerator<Uint8Array> {
    yield start(format);
    const rows = Math.max(1, Math.floor(BAND / format.width));
    for (const [index, page] of order.entries()) {
      progress(index + 1, order.length);
      const [mirror, upside] = turn(format, index);
      yield header(format, [mirror, upside]);
      const encoder = new Encoder(format, mirror);
      const bands = Math.ceil(format.height / rows);
      for (let i = 0; i < bands; i++) {
        await new Promise(resolve => setTimeout(resolve, 0)); // 描く間も、画面の操作を受け付ける
        if (canceller.cancelled) throw new Cancelled();
        const top = (upside ? bands - 1 - i : i) * rows;
        const height = Math.min(rows, format.height - top);
        const rgba = page === null ? new Uint8Array(format.width * height * 4).fill(255) : book.draw(page, top, height);
        if (rgba === null) throw new Error("read");
        // 白黒で送れないプリンターには、灰色にしてカラーで送る
        if (settings.gray && !format.gray) toGray(rgba);
        yield* encoder.rows(rgba, upside);
      }
    }
  }
  const job = common(settings, able, once ? settings.copies : 1);
  if (able.tellsDpi) job.push(["printer-resolution", ipp.resolution(able.dpi)]);
  return print(to, kind === "pwg" ? "image/pwg-raster" : "image/urf", settings, job, body(), canceller);
}

export async function follow(to: Address, id: number): Promise<Job> {
  const wanted = ["job-id", "job-state", "job-state-reasons"].map(ipp.keyword);
  const job = await send(to, ipp.request(ipp.Operation.job, address(to), [["job-id", ipp.integer(id)], ["requesting-user-name", ipp.name("Kingy")], ["requested-attributes", wanted[0], ...wanted.slice(1)]]));
  return { ...jobOf(job), printer: await printerReasons(to) };
}

export async function printerReasons(to: Address): Promise<string[]> {
  return strings(await send(to, ipp.request(ipp.Operation.printer, address(to), [["requested-attributes", ipp.keyword("printer-state-reasons")]])), "printer-state-reasons");
}

export async function cancelJob(to: Address, id: number): Promise<void> {
  await send(to, ipp.request(ipp.Operation.cancel, address(to), [["job-id", ipp.integer(id)], ["requesting-user-name", ipp.name("Kingy")]]));
}
