// 返事の本文を読む。stream: true の返事は、少しずつ「data: {JSON}」の行で届く（Server-Sent Events）
// OpenAI 互換（choices）と Claude（type: content_block_delta など）のどちらも読む
use crate::json::{self, Value};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// AI が頼んできたツールの呼び出し
#[derive(Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String, // JSON（json::Value::parse で読む）
}

// 使ったトークンの数
#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub input: u64,       // キャッシュを使わなかった入力
    pub cache_write: u64, // キャッシュに書いた入力
    pub cache_read: u64,  // キャッシュから読んだ入力
    pub output: u64,
}

pub struct Answer {
    pending: Vec<u8>, // まだ行になっていない分
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub done: bool, // 「data: [DONE]」が届いた
    pub thinking: bool, // 推論の途中（本文やツールの呼び出しが届くと終わる）
    blocks: Vec<(usize, Block)>, // Claude の返事の content（index と中身）
    pub usage: Option<Usage>,
}

// Claude の返事の content の1つ
enum Block {
    Text(String),
    Thinking { thinking: String, signature: String },
    Redacted(String),
    Tool(usize), // calls の番号
}

impl Answer {
    pub fn new() -> Answer {
        Answer { pending: Vec::new(), text: String::new(), calls: Vec::new(), done: false, thinking: false, blocks: Vec::new(), usage: None }
    }

    // 届いた本文を渡す。新しく届いた返事の文字を返す。end は本文の終わり
    pub fn feed(&mut self, body: &[u8], end: bool) -> Result<String, String> {
        self.pending.extend_from_slice(body);
        if end && self.pending.last().is_some_and(|&byte| byte != b'\n') {
            self.pending.push(b'\n');
        }
        let mut added = String::new();
        while let Some(newline) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=newline).collect();
            let line = core::str::from_utf8(&line).map_err(|_| "AI: bad reply")?.trim();
            let data = line.strip_prefix("data:").unwrap_or(line).trim_start();
            if data == "[DONE]" {
                self.done = true;
            } else if data.starts_with('{') {
                // stream に対応していないサーバーは、JSON を1つだけ返す。それも同じように読む
                self.event(&Value::parse(data).ok_or("AI: bad reply")?, &mut added)?;
            }
        }
        self.text.push_str(&added);
        Ok(added)
    }

    fn event(&mut self, event: &Value, added: &mut String) -> Result<(), String> {
        if let Some(message) = error(event) {
            return Err(message);
        }
        if event.get("choices").is_none()
            && let Some(kind) = event.get("type").and_then(Value::as_str)
        {
            return self.claude(kind, event, added);
        }
        // stream_options.include_usage で、最後に choices が空のものが届く
        if let Some(usage @ Value::Object(_)) = event.get("usage") {
            let cached = number(usage.get("prompt_tokens_details").and_then(|details| details.get("cached_tokens"))).unwrap_or(0);
            self.usage = Some(Usage {
                input: number(usage.get("prompt_tokens")).unwrap_or(0).saturating_sub(cached),
                cache_write: 0,
                cache_read: cached,
                output: number(usage.get("completion_tokens")).unwrap_or(0),
            });
        }
        let Some(choice) = event.get("choices").and_then(|choices| choices.items().first()) else {
            return Ok(()); // 使った量の知らせなど
        };
        let Some(delta) = choice.get("delta").or(choice.get("message")) else {
            return Ok(());
        };
        // 推論の中身は捨てる。届いている間だけ thinking にする
        if ["reasoning_content", "reasoning"].iter().any(|key| delta.get(key).and_then(Value::as_str).is_some_and(|text| !text.is_empty())) {
            self.thinking = true;
        }
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            if !text.is_empty() {
                self.thinking = false;
            }
            added.push_str(text);
        }
        // ツールの呼び出しは、index ごとに名前と引数が少しずつ届く
        for call in delta.get("tool_calls").map_or(&[][..], Value::items) {
            self.thinking = false;
            let id = string(call.get("id"));
            let index = match call.get("index").and_then(Value::as_f64) {
                Some(index) => index as usize,
                None if id.is_empty() => self.calls.len().saturating_sub(1),
                None => self.calls.len(),
            };
            if index > self.calls.len() {
                return Err("AI: bad reply".to_string());
            }
            if index == self.calls.len() {
                self.calls.push(ToolCall { id: String::new(), name: String::new(), arguments: String::new() });
            }
            let function = call.get("function");
            let slot = &mut self.calls[index];
            slot.id.push_str(id);
            slot.name.push_str(string(function.and_then(|function| function.get("name"))));
            slot.arguments.push_str(string(function.and_then(|function| function.get("arguments"))));
        }
        Ok(())
    }

    // Claude の返事。content の1つ1つが content_block_start で始まり、content_block_delta で少しずつ届く
    fn claude(&mut self, kind: &str, event: &Value, added: &mut String) -> Result<(), String> {
        let index = event.get("index").and_then(Value::as_f64).unwrap_or(0.0) as usize;
        match kind {
            "content_block_start" => {
                let block = event.get("content_block").ok_or("AI: bad reply")?;
                let block = match string(block.get("type")) {
                    "text" => {
                        self.thinking = false;
                        added.push_str(string(block.get("text")));
                        Block::Text(string(block.get("text")).to_string())
                    }
                    "thinking" => {
                        self.thinking = true;
                        Block::Thinking { thinking: string(block.get("thinking")).to_string(), signature: string(block.get("signature")).to_string() }
                    }
                    "redacted_thinking" => {
                        self.thinking = true;
                        Block::Redacted(string(block.get("data")).to_string())
                    }
                    "tool_use" => {
                        self.thinking = false;
                        self.calls.push(ToolCall { id: string(block.get("id")).to_string(), name: string(block.get("name")).to_string(), arguments: String::new() });
                        Block::Tool(self.calls.len() - 1)
                    }
                    _ => return Ok(()),
                };
                self.blocks.push((index, block));
            }
            "content_block_delta" => {
                let delta = event.get("delta").ok_or("AI: bad reply")?;
                let Some((_, block)) = self.blocks.iter_mut().find(|(at, _)| *at == index) else {
                    return Ok(());
                };
                match (block, string(delta.get("type"))) {
                    (Block::Text(text), "text_delta") => {
                        text.push_str(string(delta.get("text")));
                        added.push_str(string(delta.get("text")));
                    }
                    (Block::Thinking { thinking, .. }, "thinking_delta") => thinking.push_str(string(delta.get("thinking"))),
                    (Block::Thinking { signature, .. }, "signature_delta") => signature.push_str(string(delta.get("signature"))),
                    (Block::Tool(call), "input_json_delta") => self.calls[*call].arguments.push_str(string(delta.get("partial_json"))),
                    _ => {}
                }
            }
            // 使った量は message_start で届き、message_delta で増える
            "message_start" => self.claude_usage(event.get("message").and_then(|message| message.get("usage"))),
            "message_delta" => {
                if string(event.get("delta").and_then(|delta| delta.get("stop_reason"))) == "refusal" {
                    return Err("AI: the request was declined".to_string());
                }
                self.claude_usage(event.get("usage"));
            }
            "message_stop" => self.done = true,
            _ => {}
        }
        Ok(())
    }

    fn claude_usage(&mut self, usage: Option<&Value>) {
        let Some(usage) = usage else { return };
        let total = self.usage.get_or_insert_default();
        for (key, field) in [("input_tokens", &mut total.input), ("cache_creation_input_tokens", &mut total.cache_write), ("cache_read_input_tokens", &mut total.cache_read), ("output_tokens", &mut total.output)] {
            if let Some(value) = number(usage.get(key)) {
                *field = value;
            }
        }
    }

    // Claude の返事の content（JSON の配列）。推論があったときだけ返す（ツールの結果と一緒に、そのまま送り返す決まり）
    pub fn blocks(&self) -> String {
        if !self.blocks.iter().any(|(_, block)| matches!(block, Block::Thinking { .. } | Block::Redacted(_))) {
            return String::new();
        }
        let mut out = String::from("[");
        // 空の text は送り返せない
        for (_, block) in self.blocks.iter().filter(|(_, block)| !matches!(block, Block::Text(text) if text.is_empty())) {
            if out.len() > 1 {
                out.push(',');
            }
            match block {
                Block::Text(text) => {
                    out += "{\"type\":\"text\",\"text\":";
                    json::quote(&mut out, text);
                }
                Block::Thinking { thinking, signature } => {
                    out += "{\"type\":\"thinking\",\"thinking\":";
                    json::quote(&mut out, thinking);
                    out += ",\"signature\":";
                    json::quote(&mut out, signature);
                }
                Block::Redacted(data) => {
                    out += "{\"type\":\"redacted_thinking\",\"data\":";
                    json::quote(&mut out, data);
                }
                Block::Tool(call) => tool_use(&mut out, &self.calls[*call]),
            }
            out.push('}');
        }
        out.push(']');
        out
    }
}

// Claude の tool_use（閉じる } は付けない）。引数が JSON のオブジェクトでなければ {} にする
pub fn tool_use(out: &mut String, call: &ToolCall) {
    *out += "{\"type\":\"tool_use\",\"id\":";
    json::quote(out, &call.id);
    *out += ",\"name\":";
    json::quote(out, &call.name);
    *out += ",\"input\":";
    match Value::parse(&call.arguments) {
        Some(input @ Value::Object(_)) => json::write(out, &input),
        _ => *out += "{}",
    }
}

fn number(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_f64).map(|number| number as u64)
}

// 文字列の値。なければ空
fn string(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

// {"error": {"message": "..."}} や {"error": "..."} のメッセージ
pub fn error(body: &Value) -> Option<String> {
    let error = body.get("error")?;
    let message = error.get("message").unwrap_or(error).as_str().unwrap_or("unknown error");
    Some(alloc::format!("AI: {message}"))
}
