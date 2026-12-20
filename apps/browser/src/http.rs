// コネクタ browser.http。HTTP のリクエストを送り、応答を JSON で返す
use crate::net::{self, HttpResult, Url};
use ai::json::{Value, quote};
use alloc::format;
use alloc::string::String;
use fetch::http::{Request, is_token};

pub const PARAMETERS: &str = r#"{"type":"object","properties":{"url":{"type":"string"},"method":{"type":"string","default":"GET"},"headers":{"type":"object","additionalProperties":{"type":"string"}},"body":{"type":"string"}},"required":["url"]}"#;

const MAX_RESULT: usize = 32 * 1024; // チャットが受け取れる大きさ
const MAX_METADATA: usize = 8 * 1024;

pub fn http(arguments: &[u8]) -> String {
    let result = parse_request(arguments).and_then(|request| net::request(request, MAX_RESULT));
    match result {
        Ok(result) => format_response(result),
        Err(message) => format!("error: {message}"),
    }
}

fn parse_request(arguments: &[u8]) -> Result<Request, String> {
    let arguments = core::str::from_utf8(arguments).ok().and_then(Value::parse).ok_or("invalid JSON arguments")?;
    let url = arguments.get("url").and_then(Value::as_str).ok_or("url must be a string")?;
    let url = Url::parse(url, None).ok().filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or("url must be an absolute HTTP(S) URL")?;
    if !url.username().is_empty() || !url.password().is_empty() {
        return Err("url must not contain credentials".into());
    }

    let method = match arguments.get("method") {
        Some(value) => value.as_str().ok_or("method must be a string")?,
        None => "GET",
    };
    if method.is_empty() || !method.bytes().all(is_token) {
        return Err("invalid HTTP method".into());
    }
    if ["CONNECT", "TRACE", "TRACK"].iter().any(|name| method.eq_ignore_ascii_case(name)) {
        return Err("unsupported HTTP method".into());
    }
    let method = ["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT", "PATCH"]
        .into_iter()
        .find(|name| method.eq_ignore_ascii_case(name))
        .unwrap_or(method);

    let mut request = Request::new(method, url);
    // 応答が来る前に切れた接続で、同じリクエストを送り直さない
    request.headers.set("Connection", b"close");
    if let Some(headers) = arguments.get("headers") {
        let Value::Object(headers) = headers else { return Err("headers must be an object".into()) };
        for (name, value) in headers {
            let value = value.as_str().ok_or("header values must be strings")?;
            let lower = name.to_ascii_lowercase();
            if matches!(lower.as_str(), "host" | "connection" | "content-length" | "transfer-encoding" |
                "accept-encoding" | "expect" | "trailer" | "te" | "upgrade" | "cookie" | "keep-alive")
                || lower.starts_with("proxy-")
            {
                return Err(format!("unsupported request header: {lower}"));
            }
            if value.bytes().any(|b| b.is_ascii_control() && b != b'\t')
                || !request.headers.set(name, value.as_bytes())
            {
                return Err("invalid request header".into());
            }
        }
    }
    if let Some(body) = arguments.get("body") {
        let body = body.as_str().ok_or("body must be a string")?;
        if matches!(method, "GET" | "HEAD") {
            return Err("GET and HEAD cannot have a body".into());
        }
        if !request.headers.contains("Content-Type") {
            request.headers.append("Content-Type", b"text/plain;charset=UTF-8");
        }
        request.body.extend_from_slice(body.as_bytes());
    }
    Ok(request)
}

fn format_response(result: HttpResult) -> String {
    let status = result.response.status;
    let ok = (200..300).contains(&status);
    let mut out = format!("{{\"status\":{status},\"ok\":{ok},\"url\":");
    quote(&mut out, result.url.as_str());
    if out.len() > MAX_METADATA {
        return "error: response URL is too long".into();
    }
    out.push_str(",\"headers\":[");
    let mut truncated = result.truncated;
    for (i, (name, value)) in result.response.headers.iter().enumerate() {
        let start = out.len();
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        quote(&mut out, name);
        out.push(',');
        quote(&mut out, &String::from_utf8_lossy(value));
        out.push(']');
        if out.len() > MAX_METADATA {
            out.truncate(start);
            truncated = true;
            break;
        }
    }
    out.push_str("],\"body\":");
    let body = String::from_utf8_lossy(&result.body);
    let body = body.strip_prefix('\u{feff}').unwrap_or(&body);
    let end = quoted_prefix(body, MAX_RESULT - out.len() - "\"\",\"truncated\":false}".len());
    quote(&mut out, &body[..end]);
    out.push_str(if truncated || end < body.len() { ",\"truncated\":true}" } else { ",\"truncated\":false}" });
    out
}

// JSON にエスケープしても指定のバイト数に収まる先頭部分
fn quoted_prefix(text: &str, mut room: usize) -> usize {
    let mut end = 0;
    for c in text.chars() {
        let size = match c {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            '\0'..='\u{001f}' => 6,
            _ => c.len_utf8(),
        };
        if size > room {
            break;
        }
        room -= size;
        end += c.len_utf8();
    }
    end
}
