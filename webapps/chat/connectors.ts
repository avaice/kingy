// ほかのアプリから AI に聞く。質問の文をもらって、返事の文を返す
declare const kingy: {
  connector(name: string, fn: (request: string) => unknown): void;
  ai: { send(request: { messages: { role: string; content: string }[] }): AsyncIterable<{ type: string; text?: string }> };
};

kingy.connector("ask", async (question: string) => {
  let text = "";
  for await (const e of kingy.ai.send({ messages: [{ role: "user", content: question }] })) {
    if (e.type === "text") text += e.text;
  }
  return text;
});
