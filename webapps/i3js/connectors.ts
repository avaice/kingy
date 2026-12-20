// AI がツールとして呼ぶコネクタ。引数の JSON をもらって、テキストを返す
import { format, inspect, plain } from "./inspect.ts";

declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
};

const MAX_OUTPUT = 16 * 1024;
const indirect = eval;

// コードを動かして、console の出力と最後の式の値を返す。I3JS は権限を持たないので、ファイルも通信も使えない
kingy.connector("run_js", async (request: string) => {
  let code = "";
  try {
    const value = (JSON.parse(request) as Record<string, unknown>).code;
    code = typeof value === "string" ? value : "";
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
  try {
    let value = indirect(code);
    if (value instanceof Promise) value = await value;
    out.push(`=> ${plain(inspect(value))}`);
  } catch (e) {
    out.push(`Uncaught ${e instanceof Error ? `${e.name}: ${e.message}` : plain(inspect(e))}`);
  } finally {
    names.forEach((name, i) => (console[name] = original[i]));
  }
  const text = out.join("\n");
  return text.length > MAX_OUTPUT ? `${text.slice(0, MAX_OUTPUT)}\n(cut)` : text;
});
