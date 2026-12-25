// kingy.ai: 設定アプリで決めた AI（system/config/ai.ini）と話す。中身は ai クレート
//
// aiSend(system, messages, tools, onEvent) → 番号。messages・tools は JSON。messages の role "image" は画像（PNG・JPEG・GIF・WebP）で、content はパスか data URL
// 返事は pump のたびに onEvent に JSON の文字列で渡す: text・thinking・blocks・usage・tool・done・error
use crate::api::{Static, require};
use ai::json::{self, Value as Json};
use ai::{Chat, Event, Reply, Tool};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use i3engine_js::{R, Value, Vm, builtins};
use web::binding::str_arg;

const POLLS: usize = 64; // 1 回の pump で読む回数の上限（画面を止めないため）

struct Sending {
    id: i32,
    chat: Chat,
    reply: Option<Reply>,
    callback: usize, // persistent の番号
}

static SENDING: Static<Vec<Sending>> = Static(UnsafeCell::new(Vec::new()));
static NEXT: Static<i32> = Static(UnsafeCell::new(1));
static PAGE: Static<bool> = Static(UnsafeCell::new(false));

fn text(value: Option<&Json>) -> String {
    String::from(value.and_then(Json::as_str).unwrap_or(""))
}

// tools は [{ name, description, parameters }] の JSON（parameters は JSON Schema を JSON にした文字列）
fn chat(system: &str, messages: &str, tools: &str) -> Result<Chat, String> {
    let mut chat = Chat::new();
    if !system.is_empty() {
        chat.system(system);
    }
    chat.load(messages).map_err(|e| format!("kingy.ai.send: {e}"))?;
    let tools = Json::parse(tools).ok_or("kingy.ai.send: bad tools")?;
    for tool in tools.items() {
        chat.tool(Tool { name: text(tool.get("name")), description: text(tool.get("description")), parameters: text(tool.get("parameters")) });
    }
    Ok(chat)
}

fn send(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?; // 設定を読む
    require(vm, kingy::Permission::External)?;
    let system = str_arg(vm, args, 0)?;
    let messages = str_arg(vm, args, 1)?;
    let tools = str_arg(vm, args, 2)?;
    let callback = builtins::arg(args, 3);
    if !vm.is_callable(callback) {
        return Err(vm.type_error("kingy.ai.send: onEvent must be a function"));
    }
    let chat = chat(&system, &messages, &tools).map_err(|e| vm.type_error(&e))?;
    let reply = chat.send().map_err(|e| {
        let proto = vm.intr.error_proto;
        vm.make_error(proto, &e)
    })?;
    let id = *NEXT.get();
    *NEXT.get() += 1;
    let callback = vm.persist(callback);
    SENDING.get().push(Sending { id, chat, reply: Some(reply), callback });
    Ok(Value::smi(id))
}

fn cancel(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let id = vm.to_number(builtins::arg(args, 0))? as i32;
    let list = SENDING.get();
    if let Some(at) = list.iter().position(|s| s.id == id) {
        let sending = list.remove(at);
        vm.release(sending.callback);
    }
    Ok(Value::UNDEFINED)
}

fn event(kind: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = format!(r#"{{"type":"{kind}""#);
    for (key, value) in pairs {
        out += &format!(r#","{key}":"#);
        json::quote(&mut out, value);
    }
    out.push('}');
    out
}

// 次に pump が要るまでの時間（ms）
pub fn rest() -> f64 {
    if SENDING.get().is_empty() { f64::INFINITY } else { crate::net::REST_MS }
}

// 届いた分を読み、JS に渡す。送っている途中のものがあれば true
pub fn pump(vm: &mut Vm) -> bool {
    let list = SENDING.get();
    if list.is_empty() {
        return false;
    }
    let mut events: Vec<(usize, Vec<String>)> = Vec::new();
    let mut finished = Vec::new();
    for sending in list.iter_mut() {
        let mut out = Vec::new();
        for _ in 0..POLLS {
            let Some(reply) = sending.reply.as_mut() else { break };
            match reply.poll() {
                Ok(Event::Pending) => break,
                Ok(Event::Thinking) => out.push(format!(r#"{{"type":"thinking","on":{}}}"#, reply.thinking())),
                Ok(Event::Text(text)) => out.push(event("text", &[("text", &text)])),
                Ok(Event::Done) => {
                    let reply = sending.reply.take().unwrap();
                    if let Some(usage) = reply.usage() {
                        let mut model = String::new();
                        json::quote(&mut model, &reply.model);
                        out.push(format!(
                            r#"{{"type":"usage","model":{model},"input":{},"cache_write":{},"cache_read":{},"output":{}}}"#,
                            usage.input, usage.cache_write, usage.cache_read, usage.output,
                        ));
                    }
                    let blocks = reply.blocks();
                    if !blocks.is_empty() {
                        out.push(format!(r#"{{"type":"blocks","blocks":{blocks}}}"#));
                    }
                    for call in sending.chat.finish(reply) {
                        out.push(event("tool", &[("id", &call.id), ("name", &call.name), ("arguments", &call.arguments)]));
                    }
                    out.push(String::from(r#"{"type":"done"}"#));
                }
                Err(e) => {
                    sending.reply = None;
                    out.push(event("error", &[("message", &e)]));
                }
            }
        }
        if sending.reply.is_none() {
            finished.push(sending.id);
        }
        if !out.is_empty() {
            events.push((sending.callback, out));
        }
    }
    for (callback, out) in events {
        let f = vm.persistent[callback];
        if f == Value(0) {
            continue; // 途中で aiCancel された
        }
        vm.roots.push(f);
        for e in out {
            let s = vm.new_str(&e);
            if *PAGE.get() {
                web::window::call_callback(vm, f, &[s]);
            } else {
                let _ = vm.call(f, Value::UNDEFINED, &[s]);
                vm.run_jobs();
            }
        }
        vm.roots.pop();
    }
    let list = SENDING.get();
    for id in finished {
        if let Some(at) = list.iter().position(|s| s.id == id) {
            let sending = list.remove(at);
            vm.release(sending.callback);
        }
    }
    !list.is_empty()
}

pub fn install(vm: &mut Vm, natives: Value, page: bool) {
    *PAGE.get() = page;
    builtins::method(vm, natives, "aiSend", 4, send);
    builtins::method(vm, natives, "aiCancel", 1, cancel);
}
