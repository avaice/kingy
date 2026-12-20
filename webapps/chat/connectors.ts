// ほかのアプリや AI から呼ぶコネクタ。引数の JSON をもらって、テキストを返す。失敗は "error: ..." で返す
declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  readFile(path: string): string | null;
  writeFile(path: string, text: string): boolean;
  createDir(path: string): boolean;
  timeZone: string;
  ai: { send(request: { messages: { role: string; content: string }[] }): AsyncIterable<{ type: string; text?: string }> };
};

const DIR = "chat"; // main.ts と同じ
const MEMORY = `${DIR}/memory.txt`; // AI が覚えておくこと。1 行に 1 つ。main.ts がシステムプロンプトに入れる
const MAX_MEMORY = 8 * 1024;
const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

function args(request: string): Record<string, unknown> {
  try {
    const value = JSON.parse(request);
    return value && typeof value === "object" ? value : {};
  } catch {
    return {};
  }
}

// ほかのアプリから AI に聞く。質問の文をもらって、返事の文を返す
kingy.connector("ask", async (question: string) => {
  let text = "";
  for await (const e of kingy.ai.send({ messages: [{ role: "user", content: question }] })) {
    if (e.type === "text") text += e.text;
  }
  return text;
});

kingy.connector("get_datetime", () => {
  const now = new Date();
  const two = (n: number): string => String(n).padStart(2, "0");
  const offset = -now.getTimezoneOffset();
  const zone = `UTC${offset < 0 ? "-" : "+"}${two(Math.floor(Math.abs(offset) / 60))}:${two(Math.abs(offset) % 60)}`;
  return `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())} ${two(now.getHours())}:${two(now.getMinutes())} ${DAYS[now.getDay()]}, ${kingy.timeZone} (${zone})`;
});

function memory(): string[] {
  return (kingy.readFile(MEMORY) ?? "").split("\n").filter(line => line.trim() !== "");
}

function saveMemory(lines: string[]): boolean {
  kingy.createDir(DIR); // すでにあれば何も起きない
  return kingy.writeFile(MEMORY, lines.map(line => `${line}\n`).join(""));
}

kingy.connector("remember", (request: string) => {
  const text = String(args(request).text ?? "").replace(/\s+/g, " ").trim();
  if (text === "") return "error: text is empty";
  const lines = memory();
  if (lines.includes(text)) return "ok";
  if ([...lines, text].join("\n").length > MAX_MEMORY) return "error: memory is full. Forget something first";
  return saveMemory([...lines, text]) ? "ok" : "error: could not save";
});

kingy.connector("forget", (request: string) => {
  const text = String(args(request).text ?? "").trim().toLowerCase();
  if (text === "") return "error: text is empty";
  const lines = memory();
  const kept = lines.filter(line => !line.toLowerCase().includes(text));
  if (kept.length === lines.length) return "error: nothing matched";
  return saveMemory(kept) ? `forgot ${lines.length - kept.length} item(s)` : "error: could not save";
});

// やることの一覧。会話に残るので、ここでは覚えない
kingy.connector("set_todos", (request: string) => {
  const todos = args(request).todos;
  if (!Array.isArray(todos)) return "error: todos must be an array";
  const marks: Record<string, string> = { done: "[x]", doing: "[>]", todo: "[ ]" };
  return todos.map((item: unknown) => {
    const todo = (item && typeof item === "object" ? item : {}) as Record<string, unknown>;
    return `${marks[String(todo.status)] ?? "[ ]"} ${String(todo.text ?? "")}`;
  }).join("\n") || "no todos";
});
