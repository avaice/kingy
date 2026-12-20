// 返事の本文を読む。stream: true の返事は、少しずつ「data: {JSON}」の行で届く（Server-Sent Events）
use crate::json::Value;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// AI が頼んできたツールの呼び出し
#[derive(Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String, // JSON（json::Value::parse で読む）
}

pub struct Answer {
    pending: Vec<u8>, // まだ行になっていない分
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub done: bool, // 「data: [DONE]」が届いた
    pub thinking: bool, // 推論の途中（本文やツールの呼び出しが届くと終わる）
}

impl Answer {
    pub fn new() -> Answer {
        Answer { pending: Vec::new(), text: String::new(), calls: Vec::new(), done: false, thinking: false }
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
