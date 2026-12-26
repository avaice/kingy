// プリンターに HTTP で 1 回 POST する。fetch は LAN のプリンターに届かない（CORS の許しを返さない）ので、直接つなぐ
export interface Connection {
  read(): Promise<Uint8Array | null>;
  write(data: Uint8Array): Promise<void>;
  close(): void;
}
export interface Address { host: string; port: number; path: string; tls: boolean; certificate: string }

declare const kingy: {
  connect(host: string, port: number, options: { tls: boolean; certificate: string }): Promise<Connection>;
};

const REPLY_MS = 120_000; // 送り終えてから、返事を待つ時間
const MAX_REPLY = 4 << 20;

export class HttpError extends Error {
  status: number;
  constructor(status: number) {
    super("http");
    this.status = status;
  }
}

export class Cancelled extends Error {}

// 送っている途中でやめるためのもの
export class Canceller {
  cancelled = false;
  connection: Connection | null = null;
  cancel(): void {
    this.cancelled = true;
    this.connection?.close();
  }
}

const encode = (text: string): Uint8Array => new TextEncoder().encode(text);

function join(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((sum: number, part: Uint8Array): number => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

function find(data: Uint8Array, what: number[], from: number): number {
  for (let i = from; i + what.length <= data.length; i++) {
    if (what.every((byte: number, k: number): boolean => data[i + k] === byte)) return i;
  }
  return -1;
}

// 届いた分から返事を取り出す。まだ足りなければ null
function parse(data: Uint8Array, ended: boolean): { status: number; body: Uint8Array } | null {
  let start = 0;
  for (;;) {
    const end = find(data, [13, 10, 13, 10], start);
    if (end < 0) return null;
    const head = new TextDecoder().decode(data.subarray(start, end));
    const status = Number(/^HTTP\/1\.\d (\d{3})/.exec(head)?.[1] ?? 0);
    if (status === 0) throw new HttpError(0);
    start = end + 4;
    if (status < 200) continue; // 100 Continue など
    const body = data.subarray(start);
    if (/^transfer-encoding:.*chunked/im.test(head)) {
      const whole = unchunk(body);
      return whole && { status, body: whole };
    }
    const length = /^content-length: *(\d+)/im.exec(head);
    if (length) return body.length >= Number(length[1]) ? { status, body: body.subarray(0, Number(length[1])) } : null;
    return ended ? { status, body } : null;
  }
}

function unchunk(data: Uint8Array): Uint8Array | null {
  const parts: Uint8Array[] = [];
  let at = 0;
  for (;;) {
    const end = find(data, [13, 10], at);
    if (end < 0) return null;
    const size = parseInt(new TextDecoder().decode(data.subarray(at, end)), 16);
    if (!(size >= 0)) throw new HttpError(0);
    if (size === 0) return join(parts);
    at = end + 2;
    if (at + size + 2 > data.length) return null;
    parts.push(data.subarray(at, at + size));
    at += size + 2;
  }
}

async function reply(connection: Connection): Promise<Uint8Array> {
  let data = new Uint8Array(0);
  for (;;) {
    const part = await connection.read();
    if (part !== null) data = join([data, part]);
    const got = parse(data, part === null);
    if (got) {
      if (got.status !== 200) throw new HttpError(got.status);
      return got.body;
    }
    if (part === null || data.length > MAX_REPLY) throw new HttpError(0);
  }
}

// head を送り、続けて body を送る。body の長さは先に分からなくてよい（chunked で送る）
export async function post(to: Address, head: Uint8Array, body: AsyncIterable<Uint8Array> | null, canceller: Canceller): Promise<Uint8Array> {
  const connection = await kingy.connect(to.host, to.port, { tls: to.tls, certificate: to.certificate });
  canceller.connection = connection;
  let timer = 0;
  try {
    if (canceller.cancelled) throw new Cancelled();
    const size = body === null ? `Content-Length: ${head.length}` : "Transfer-Encoding: chunked";
    const lines = `POST ${to.path} HTTP/1.1\r\nHost: ${to.host}:${to.port}\r\nUser-Agent: Kingy\r\nContent-Type: application/ipp\r\n${size}\r\nConnection: close\r\n\r\n`;
    const chunk = (data: Uint8Array): Uint8Array => join([encode(`${data.length.toString(16)}\r\n`), data, encode("\r\n")]);
    await connection.write(join([encode(lines), body === null ? head : chunk(head)]));
    if (body !== null) {
      let open = true;
      for await (const part of body) {
        // プリンターが途中で断って閉じることがある。理由は返事にある
        await connection.write(chunk(part)).catch(() => { open = false; });
        if (canceller.cancelled) throw new Cancelled();
        if (!open) break;
      }
      if (open) await connection.write(encode("0\r\n\r\n"));
    }
    timer = setTimeout(() => connection.close(), REPLY_MS);
    return await reply(connection);
  } catch (error) {
    if (canceller.cancelled) throw new Cancelled();
    throw error;
  } finally {
    clearTimeout(timer);
    canceller.connection = null;
    connection.close();
  }
}
