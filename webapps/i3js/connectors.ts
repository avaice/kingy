// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す
import { format, inspect, plain } from "./inspect.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
};

const MAX_OUTPUT = 16 * 1024;
const indirect = eval;

// コードを動かして、最後の式の値と console の出力を返す。使える権限は引数 permissions のものだけ（webview の connector.rs が絞る）。
// 1 行目で成否が分かる: うまくいけば "=> 値"、例外が捕まえられなければ "error: Uncaught …"
kingy.connector("run_js", async (request: string) => {
  let code = "";
  let permissions: unknown = [];
  try {
    const args = JSON.parse(request) as Record<string, unknown>;
    code = typeof args.code === "string" ? args.code : "";
    permissions = args.permissions ?? [];
  } catch {
    return "error: bad request";
  }
  const out: string[] = [];
  const names = ["log", "info", "debug", "warn", "error"] as const;
  const original = names.map(name => console[name]);
  for (const name of names) {
    console[name] = (...args: unknown[]): void => {
      out.push(plain(format(args)));
    };
  }
  let first: string;
  try {
    let value = indirect(code);
    if (value instanceof Promise) value = await value;
    first = `=> ${plain(inspect(value))}`;
  } catch (e) {
    const given = Array.isArray(permissions) && permissions.length > 0 ? permissions.join(", ") : "none";
    first = `error: Uncaught ${e instanceof Error ? `${e.name}: ${e.message}` : plain(inspect(e))}\npermissions given: ${given}`;
  } finally {
    names.forEach((name, i) => (console[name] = original[i]));
  }
  const text = [first, ...out].join("\n");
  return text.length > MAX_OUTPUT ? `${text.slice(0, MAX_OUTPUT)}\n(cut)` : text;
});
