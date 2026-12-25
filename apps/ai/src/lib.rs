// OpenAI 互換の API（/chat/completions）か Claude の API（/messages）で AI と会話する。つなぎ先は設定アプリが system/config/ai.ini に書く
//
//   let mut chat = ai::Chat::new();
//   chat.user("hello");
//   let mut reply = chat.send()?;
//   loop {
//       match reply.poll()? {
//           ai::Event::Text(text) => ..., // 新しく届いた分
//           ai::Event::Pending => ...,    // まだ届いていない。画面を描いたり、キーを見たりできる
//           ai::Event::Thinking => ...,   // 推論を始めた・終えた。reply.thinking() で見る（中身は見せない）
//           ai::Event::Done => break,
//       }
//   }
//   for call in chat.finish(reply) {      // ツールを頼まれたら、結果を足してもう一度 send する
//       chat.tool_result(&call.id, "...");
//   }
#![no_std]

extern crate alloc;

mod http;
pub mod json;
mod sse;
mod stream;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use http::{Decoder, Url};
use sse::Answer;
pub use sse::{ToolCall, Usage};
use stream::Stream;

const CONFIG: &str = "system/config/ai.ini";
const PROMPT: &str = "system/config/ai_prompt.txt";
const TIMEOUT: u64 = 120; // 何も届かないまま待つ時間（秒）
const WRITE: usize = 8 * 1024; // 1回に送る量
const MAX_TOKENS: u32 = 32000; // Claude の返事の長さの上限（Claude では必ず送る）

// 起動してからの秒数。時計を合わせても変わらない
fn seconds() -> u64 {
    kingy::ticks() / kingy::ticks_per_second().max(1)
}

struct Config {
    claude: bool,     // api=claude。Claude の API で話す
    endpoint: String, // "https://api.openai.com/v1" や "https://api.anthropic.com/v1"
    api_key: String,  // なければ空
    model: String,
    effort: String, // "low" など。推論の強さ。なければ空で、送らない（Claude では送らない）
    gateway_only: String, // Vercel AI Gateway で使うプロバイダ。なければ空
    prompt: String, // ユーザーが設定アプリで書いた、AI への指示。なければ空
    vision: bool,   // 画像を送る。ai.ini に vision=off と書くと送らない（画像が読めないモデル用）
}

impl Config {
    fn load() -> Option<Config> {
        let mut buf = [0; 1024];
        let len = kingy::read_file(CONFIG, &mut buf)?.min(buf.len());
        let text = core::str::from_utf8(&buf[..len]).ok()?;
        let value = |key| kingy::config_value(text, key).unwrap_or("").to_string();
        let mut prompt = alloc::vec![0; 2048];
        let len = kingy::read_file(PROMPT, &mut prompt).unwrap_or(0).min(prompt.len());
        let prompt = String::from_utf8_lossy(&prompt[..len]).trim().to_string();
        let config = Config {
            claude: value("api") == "claude",
            endpoint: value("endpoint"),
            api_key: value("api_key"),
            model: value("model"),
            effort: value("effort"),
            gateway_only: value("gateway_only"),
            prompt,
            vision: value("vision") != "off",
        };
        (!config.endpoint.is_empty() && !config.model.is_empty()).then_some(config)
    }
}

// AI が呼べるツール
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: String, // 引数の JSON Schema（{"type":"object","properties":{...}}）
}

enum Message {
    System(String),
    User(String),
    Assistant { text: String, calls: Vec<ToolCall>, blocks: String }, // blocks: Claude の返事の content（JSON の配列）。推論がなければ空
    Tool { id: String, result: String },
    Image(Vec<u8>), // ツールの結果に付ける画像（PNG・JPEG・GIF・WebP）。保存しない
}

// 会話。これまでのやりとりを覚えていて、send のたびに全部送る
pub struct Chat {
    messages: Vec<Message>,
    tools: Vec<Tool>,
}

impl Chat {
    pub fn new() -> Chat {
        Chat { messages: Vec::new(), tools: Vec::new() }
    }

    // AI への指示
    pub fn system(&mut self, text: &str) {
        self.messages.push(Message::System(text.to_string()));
    }

    pub fn user(&mut self, text: &str) {
        self.messages.push(Message::User(text.to_string()));
    }

    pub fn tool(&mut self, tool: Tool) {
        self.tools.push(tool);
    }

    // 頼まれたツールの結果
    pub fn tool_result(&mut self, id: &str, result: &str) {
        self.messages.push(Message::Tool { id: id.to_string(), result: result.to_string() });
    }

    // ツールの結果に付ける画像（PNG・JPEG・GIF・WebP）。会話の途中を変えると推論やキャッシュが使えなくなるので、前の画像も残す
    pub fn image(&mut self, bytes: Vec<u8>) {
        self.messages.push(Message::Image(bytes));
    }

    // これまでのやりとりを送る。返事は Reply の poll で少しずつ受け取る
    pub fn send(&self) -> Result<Reply, String> {
        let config = Config::load().ok_or_else(|| kingy::tr("Set up AI in Settings", "設定アプリで AI を設定してください").to_string())?;
        let url = Url::parse(&config.endpoint).ok_or_else(|| kingy::tr("The AI endpoint must start with http:// or https://", "AI のエンドポイントは http:// か https:// で始めてください").to_string())?;
        let body = if config.claude { self.claude_body(&config) } else { self.body(&config, &url) };
        let mut request = format!(
            "POST {}/{} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Kingy\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n",
            url.path, if config.claude { "messages" } else { "chat/completions" }, url.authority, body.len(),
        );
        if config.claude {
            request += "anthropic-version: 2023-06-01\r\n";
            if !config.api_key.is_empty() {
                request += &format!("x-api-key: {}\r\n", config.api_key);
            }
        } else if !config.api_key.is_empty() {
            request += &format!("Authorization: Bearer {}\r\n", config.api_key);
        }
        request += "\r\n";
        request += &body;

        let mut reply = Reply { model: config.model, stream: Some(Stream::connect(&url)?), decoder: Decoder::new(), answer: Answer::new(), error: Vec::new(), heard: seconds() };
        for part in request.as_bytes().chunks(WRITE) {
            reply.stream.as_mut().unwrap().write_all(part)?;
        }
        Ok(reply)
    }

    // 終わった返事を会話に足して、AI が頼んできたツールの呼び出しを返す
    pub fn finish(&mut self, mut reply: Reply) -> Vec<ToolCall> {
        let blocks = reply.answer.blocks();
        let text = core::mem::take(&mut reply.answer.text);
        let mut calls = core::mem::take(&mut reply.answer.calls);
        for call in &mut calls {
            if call.arguments.is_empty() {
                call.arguments += "{}";
            }
        }
        self.messages.push(Message::Assistant { text, calls: calls.clone(), blocks });
        calls
    }

    // system 以外のやりとりを JSON（OpenAI 互換の API の messages と同じ形の配列）にする。load で戻せる
    // Claude の推論は、assistant の blocks に入れる
    pub fn save(&self) -> String {
        let messages: Vec<String> = self.messages.iter().filter(|message| !matches!(message, Message::System(_) | Message::Image(_))).map(|message| message.json(true)).collect();
        format!("[{}]", messages.join(","))
    }

    // save で作った JSON のやりとりを、会話の後ろに足す。
    // role が "image" のものは画像で、content は data URL かファイルのパス（MAX_IMAGE まで）
    pub fn load(&mut self, json: &str) -> Result<(), String> {
        let string = |value: Option<&json::Value>| value.and_then(json::Value::as_str).unwrap_or("").to_string();
        let bad = || String::from("bad messages");
        for message in json::Value::parse(json).ok_or_else(bad)?.items() {
            let text = string(message.get("content"));
            self.messages.push(match message.get("role").and_then(json::Value::as_str).ok_or_else(bad)? {
                "user" => Message::User(text),
                "image" => Message::Image(image_bytes(&text)?),
                "tool" => Message::Tool { id: string(message.get("tool_call_id")), result: text },
                "assistant" => {
                    let calls = message.get("tool_calls").map_or(&[][..], json::Value::items).iter().map(|call| {
                        let function = call.get("function");
                        ToolCall {
                            id: string(call.get("id")),
                            name: string(function.and_then(|function| function.get("name"))),
                            arguments: string(function.and_then(|function| function.get("arguments"))),
                        }
                    });
                    let mut blocks = String::new();
                    if let Some(value @ json::Value::Array(_)) = message.get("blocks") {
                        json::write(&mut blocks, value);
                    }
                    Message::Assistant { text, calls: calls.collect(), blocks }
                }
                _ => return Err(bad()),
            });
        }
        Ok(())
    }

    // API に送る JSON。prompt は最初の system の後ろに付け足す（system で始まらない会話なら、先頭に足す）
    fn body(&self, config: &Config, url: &Url) -> String {
        let mut prompt = config.prompt.as_str();
        let mut messages = Vec::new();
        if !prompt.is_empty() && !matches!(self.messages.first(), Some(Message::System(_))) {
            messages.push(Message::System(core::mem::take(&mut prompt).to_string()).json(false));
        }
        for message in &self.messages {
            if matches!(message, Message::Image(_)) && !config.vision {
                continue;
            }
            messages.push(match message {
                Message::System(text) if !prompt.is_empty() => Message::System(format!("{text}\n\n{}", core::mem::take(&mut prompt))).json(false),
                _ => message.json(false),
            });
        }
        let mut body = String::from("{\"model\":");
        json::quote(&mut body, &config.model);
        body += &format!(",\"stream\":true,\"stream_options\":{{\"include_usage\":true}},\"messages\":[{}]", messages.join(","));
        if !config.effort.is_empty() {
            body += ",\"reasoning_effort\":";
            json::quote(&mut body, &config.effort);
        }
        if url.tls && url.host.eq_ignore_ascii_case("ai-gateway.vercel.sh") && !config.gateway_only.is_empty() {
            body += ",\"providerOptions\":{\"gateway\":{\"only\":[";
            json::quote(&mut body, &config.gateway_only);
            body += "]}}";
        }
        if !self.tools.is_empty() {
            body += ",\"tools\":[";
            for (i, tool) in self.tools.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body += "{\"type\":\"function\",\"function\":{\"name\":";
                json::quote(&mut body, &tool.name);
                body += ",\"description\":";
                json::quote(&mut body, &tool.description);
                body += &format!(",\"parameters\":{}}}}}", tool.parameters);
            }
            body.push(']');
        }
        body.push('}');
        body
    }

    // Claude の API に送る JSON。system は1つにまとめ、ツールの結果は user の tool_result にする
    fn claude_body(&self, config: &Config) -> String {
        let mut system: Vec<&str> = self.messages.iter().filter_map(|message| if let Message::System(text) = message { Some(text.as_str()) } else { None }).collect();
        if !config.prompt.is_empty() {
            system.push(&config.prompt);
        }
        // (role, content の中身)。同じ role が続いたら1つにまとめる
        let mut turns: Vec<(&str, Vec<String>)> = Vec::new();
        // 足したブロックの場所を返す
        let mut add = |role: &'static str, block: String| {
            match turns.last_mut() {
                Some((last, blocks)) if *last == role => blocks.push(block),
                _ => turns.push((role, alloc::vec![block])),
            }
            (turns.len() - 1, turns.last().unwrap().1.len() - 1)
        };
        let text = |text: &str| {
            let mut json = String::from("{\"type\":\"text\",\"text\":");
            json::quote(&mut json, text);
            json.push('}');
            json
        };
        // キャッシュの区切りを置く、最後のブロック
        let mut last = None;
        for message in &self.messages {
            match message {
                Message::System(_) => {}
                Message::User(content) if content.is_empty() => {}
                Message::User(content) => last = Some(add("user", text(content))),
                Message::Assistant { blocks, .. } if blocks.len() > 2 => last = Some(add("assistant", blocks[1..blocks.len() - 1].to_string())),
                Message::Assistant { text: content, calls, .. } => {
                    if !content.is_empty() {
                        last = Some(add("assistant", text(content)));
                    }
                    for call in calls {
                        let mut json = String::new();
                        sse::tool_use(&mut json, call);
                        json.push('}');
                        last = Some(add("assistant", json));
                    }
                }
                Message::Tool { id, result } => {
                    let mut json = String::from("{\"type\":\"tool_result\",\"tool_use_id\":");
                    json::quote(&mut json, id);
                    json += ",\"content\":";
                    json::quote(&mut json, result);
                    json.push('}');
                    last = Some(add("user", json));
                }
                Message::Image(_) if !config.vision => {}
                Message::Image(bytes) => {
                    add("user", text("The image from the tool result above."));
                    let mut json = format!("{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"{}\",\"data\":\"", image_type(bytes));
                    base64(&mut json, bytes);
                    json += "\"}}";
                    last = Some(add("user", json));
                }
            }
        }
        if let Some((turn, block)) = last {
            let block = &mut turns[turn].1[block];
            block.pop(); // 閉じる }
            *block += ",\"cache_control\":{\"type\":\"ephemeral\"}}";
        }

        let mut body = String::from("{\"model\":");
        json::quote(&mut body, &config.model);
        body += &format!(",\"max_tokens\":{MAX_TOKENS},\"stream\":true");
        if !system.is_empty() {
            body += ",\"system\":";
            json::quote(&mut body, &system.join("\n\n"));
        }
        let messages: Vec<String> = turns.iter().map(|(role, blocks)| format!("{{\"role\":\"{role}\",\"content\":[{}]}}", blocks.join(","))).collect();
        body += &format!(",\"messages\":[{}]", messages.join(","));
        if !self.tools.is_empty() {
            body += ",\"tools\":[";
            for (i, tool) in self.tools.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body += "{\"name\":";
                json::quote(&mut body, &tool.name);
                body += ",\"description\":";
                json::quote(&mut body, &tool.description);
                body += &format!(",\"input_schema\":{}}}", tool.parameters);
            }
            body.push(']');
        }
        body.push('}');
        body
    }
}

pub const MAX_IMAGE: usize = 256 * 1024;

// 画像の中身。text は data URL かファイルのパス
fn image_bytes(text: &str) -> Result<Vec<u8>, String> {
    let bytes = match text.strip_prefix("data:") {
        Some(data) => data.split_once(";base64,").filter(|(kind, _)| kind.starts_with("image/")).and_then(|(_, b)| base64_decode(b)).ok_or("bad image")?,
        None => {
            let size = kingy::read_file(text, &mut []).ok_or_else(|| format!("cannot read {text}"))?;
            if size > MAX_IMAGE {
                return Err(format!("{text} is too large"));
            }
            let mut bytes = alloc::vec![0; size];
            kingy::read_file(text, &mut bytes).ok_or_else(|| format!("cannot read {text}"))?;
            bytes
        }
    };
    if bytes.len() > MAX_IMAGE {
        return Err(String::from("the image is too large"));
    }
    Ok(bytes)
}

// 画像の種類（先頭のバイトで見分ける）
fn image_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/png"
    }
}

impl Message {
    // OpenAI 互換の API の messages に入れる形の JSON。save なら、assistant に Claude の blocks も入れる
    fn json(&self, save: bool) -> String {
        if let Message::Image(bytes) = self {
            let mut json = format!("{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"The image from the tool result above.\"}},{{\"type\":\"image_url\",\"image_url\":{{\"url\":\"data:{};base64,", image_type(bytes));
            base64(&mut json, bytes);
            json += "\"}}]}";
            return json;
        }
        let (role, text) = match self {
            Message::System(text) => ("system", text),
            Message::User(text) => ("user", text),
            Message::Assistant { text, .. } => ("assistant", text),
            Message::Tool { result, .. } => ("tool", result),
            Message::Image(_) => unreachable!(),
        };
        let mut json = format!("{{\"role\":\"{role}\",\"content\":");
        json::quote(&mut json, text);
        match self {
            Message::Assistant { calls, .. } if !calls.is_empty() => {
                json += ",\"tool_calls\":[";
                for (i, call) in calls.iter().enumerate() {
                    if i > 0 {
                        json.push(',');
                    }
                    json += "{\"type\":\"function\",\"id\":";
                    json::quote(&mut json, &call.id);
                    json += ",\"function\":{\"name\":";
                    json::quote(&mut json, &call.name);
                    json += ",\"arguments\":";
                    json::quote(&mut json, &call.arguments);
                    json += "}}";
                }
                json.push(']');
            }
            Message::Tool { id, .. } => {
                json += ",\"tool_call_id\":";
                json::quote(&mut json, id);
            }
            _ => {}
        }
        if let Message::Assistant { blocks, .. } = self
            && save
            && !blocks.is_empty()
        {
            json += ",\"blocks\":";
            json += blocks;
        }
        json.push('}');
        json
    }
}

// base64 を戻す。正しくなければ None
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut n) = (0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

pub fn base64(out: &mut String, data: &[u8]) {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
}

// poll の結果
pub enum Event {
    Pending,      // まだ届いていない
    Thinking,     // 推論中かどうかが変わった。Reply::thinking で見る
    Text(String), // 新しく届いた返事の文字
    Done,         // 返事が終わった
}

// 届いている途中の返事。捨てると、そこで受け取るのをやめる
pub struct Reply {
    pub model: String, // 設定のモデル名
    stream: Option<Stream>, // 終わったら閉じて None にする（カーネルの接続の枠は限られているので、すぐに返す）
    decoder: Decoder,
    answer: Answer,
    error: Vec<u8>, // エラー（200 以外）の本文
    heard: u64,     // 最後に何か届いた時刻（seconds）
}

impl Reply {
    // 待たずに、届いている分だけ読む
    pub fn poll(&mut self) -> Result<Event, String> {
        let Some(stream) = &mut self.stream else {
            return Ok(Event::Done);
        };
        let mut buf = [0; 4096];
        let Some(n) = stream.try_read(&mut buf)? else {
            if seconds().saturating_sub(self.heard) > TIMEOUT {
                return Err("AI: no reply".to_string());
            }
            return Ok(Event::Pending);
        };
        self.heard = seconds();
        let mut body = Vec::new();
        let end = self.decoder.feed(&buf[..n], &mut body)? || n == 0;
        if end && self.decoder.status == 0 {
            return Err("AI: no reply".to_string()); // ヘッダも届かないうちに切れた
        }

        if self.decoder.status != 200 && self.decoder.status != 0 {
            self.error.extend_from_slice(&body);
            if !end {
                return Ok(Event::Pending);
            }
            let message = core::str::from_utf8(&self.error).ok().and_then(json::Value::parse).and_then(|body| sse::error(&body));
            return Err(message.unwrap_or_else(|| format!("AI: HTTP {}", self.decoder.status)));
        }
        let thinking = self.answer.thinking;
        let text = self.answer.feed(&body, end)?;
        if end || self.answer.done {
            self.close();
        }
        Ok(match text.is_empty() {
            false => Event::Text(text),
            true if self.stream.is_none() => Event::Done,
            true if self.answer.thinking != thinking => Event::Thinking,
            true => Event::Pending,
        })
    }

    // 推論中（返事の本文より前に、考えている）
    pub fn thinking(&self) -> bool {
        self.answer.thinking
    }

    // 使ったトークンの数。サーバーが知らせてこなければ None
    pub fn usage(&self) -> Option<Usage> {
        self.answer.usage
    }

    // Claude の返事の content（JSON の配列）。推論がなければ空。assistant の blocks に入れて送り返す
    pub fn blocks(&self) -> String {
        self.answer.blocks()
    }

    // 返事が終わるまで待って、全文を返す（画面を持たないサービス向け。待つ間に届いたキーは捨てる）
    pub fn wait(mut self) -> Result<String, String> {
        loop {
            match self.poll()? {
                Event::Done => return Ok(core::mem::take(&mut self.answer.text)),
                Event::Pending | Event::Thinking => {
                    let _ = kingy::get_key_code();
                    kingy::wait(kingy::IDLE_MS);
                }
                Event::Text(_) => {}
            }
        }
    }

    fn close(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.close();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.close();
    }
}
