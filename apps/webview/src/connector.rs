// HTML アプリのコネクタ。パッケージの connectors.ts（か .js）を、文書のないページでモジュールとして動かし、
// kingy.connector で登録された関数を呼ぶ。戻り値（Promise なら終わった値）が返事。文字列でなければ JSON にする。
// fetch とタイマーが使える。fetch は Cookie を使わず、CORS を検査しない（ページでない実行環境として）
use crate::api;
use crate::live::{now_ms, random_seed, start_fetch_as};
use crate::net::{Delivery, Streams};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;
use i3engine_js::{R, Value, Vm};
use package::Package;
use web::net::NetRequest;

const HEAP: usize = 128 << 20; // 番地だけなので、使うまでメモリは要らない
const TIME_LIMIT_SECS: u64 = 60;

#[derive(Default)]
struct Shared {
    streams: Option<Streams>,
    errors: Vec<String>, // 捕まえられなかったエラー
}

struct Host(Rc<RefCell<Shared>>);

impl web::Embedder for Host {
    fn console(&mut self, level: u8, message: &str) {
        if level == 2 && message.starts_with("Uncaught ") && let Ok(mut shared) = self.0.try_borrow_mut() {
            shared.errors.push(String::from(&message["Uncaught ".len()..]));
        }
    }

    fn now(&mut self) -> f64 {
        now_ms()
    }

    fn code_cache(&mut self) -> Option<Arc<web::CodeCache>> {
        Some(crate::live::code_cache())
    }

    fn fetch(&mut self, id: u32, req: &NetRequest) {
        let Ok(mut shared) = self.0.try_borrow_mut() else { return };
        start_fetch_as(shared.streams.get_or_insert_with(Streams::new), id, req, false);
    }

    fn abort(&mut self, id: u32) {
        if let Ok(mut shared) = self.0.try_borrow_mut() && let Some(streams) = shared.streams.as_mut() {
            streams.abort(id);
        }
    }

    fn cors(&mut self) -> bool {
        false
    }

    fn environment(&mut self) -> web::location::Environment {
        web::location::Environment {
            language: String::from(if kingy::language() == kingy::Language::Japanese { "ja-JP" } else { "en-US" }),
            ..web::location::Environment::default()
        }
    }

    fn random(&mut self) -> u64 {
        random_seed()
    }
}

// "./a/../b.ts" を from（パッケージの中のパス）から見たパスにする
fn join(from: &str, spec: &str) -> Option<String> {
    if !(spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/')) {
        return None;
    }
    let mut parts: Vec<&str> = if spec.starts_with('/') { Vec::new() } else { from.split('/').collect() };
    parts.pop(); // ファイルの名前
    for p in spec.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn load(vm: &mut Vm, pkg: &Package, path: &str, ids: &mut BTreeMap<String, u32>) -> Result<u32, String> {
    if let Some(&id) = ids.get(path) {
        return Ok(id);
    }
    let bytes = pkg.file(path).ok_or_else(|| format!("Error: Cannot find module '{path}'"))?;
    let text = String::from_utf8_lossy(bytes).into_owned();
    let text = if path.ends_with(".ts") { i3engine_js::strip_module_types(&text, path)? } else { text };
    let id = vm.module_compile(text, path)?;
    ids.insert(String::from(path), id);
    let requests: Vec<String> = vm.module_requests(id).to_vec();
    for (i, r) in requests.iter().enumerate() {
        let dep = join(path, r).ok_or_else(|| format!("TypeError: Failed to resolve module specifier '{r}' (imported by {path})"))?;
        let dep = load(vm, pkg, &dep, ids)?;
        vm.module_set_request(id, i, dep);
    }
    Ok(id)
}

struct Done(core::cell::UnsafeCell<Option<String>>);
unsafe impl Sync for Done {} // アプリは1つの流れでしか動かない
static DONE: Done = Done(core::cell::UnsafeCell::new(None));

fn done(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let v = i3engine_js::builtins::arg(args, 0);
    let s = vm.to_string(v)?;
    let s = vm.to_rust(s);
    unsafe { *DONE.0.get() = Some(s) };
    Ok(Value::UNDEFINED)
}

// permission_argument のコネクタに残す権限: 引数 permissions のうち、コネクタが持ち、AI に禁止していないもの（preview.rs と同じ）
fn requested(request: &[u8]) -> Result<u8, String> {
    const WRONG: &str = "permissions must be an array of \"Read\", \"Write\", \"External\" and \"Settings\"";
    let json = package::json::parse(&String::from_utf8_lossy(request)).map_err(|_| "bad request")?;
    let names: Vec<&str> = match json.get("permissions") {
        None => Vec::new(),
        Some(package::json::Json::Arr(list)) => list.iter().map(|v| v.as_str().ok_or(WRONG)).collect::<Result<_, _>>()?,
        Some(_) => return Err(String::from(WRONG)),
    };
    let mut keep = 0;
    for name in names {
        let p = kingy::Permission::ALL.into_iter().find(|&p| api::permission_name(p).eq_ignore_ascii_case(name)).ok_or(WRONG)?;
        let name = api::permission_name(p);
        if !api::allowed(p) {
            return Err(format!("this tool cannot have the {name} permission"));
        }
        if kingy::access(p) == kingy::Access::Restrict {
            return Err(format!("the {name} permission is turned off for AI in Settings"));
        }
        keep |= p as u8;
    }
    Ok(keep)
}

// 返事の文字列。うまくいかなければ "error: …"
pub fn serve(name: &str, bytes: &[u8], connector: &str, request: &[u8]) -> String {
    match run(name, bytes, connector, request) {
        Ok(s) => s,
        Err(e) => format!("error: {e}"),
    }
}

fn run(name: &str, bytes: &[u8], connector: &str, request: &[u8]) -> Result<String, String> {
    let pkg = Package::open(bytes).ok_or("not an app package")?;
    let entry = ["connectors.ts", "connectors.js"].into_iter().find(|p| pkg.file(p).is_some()).ok_or("connectors.ts is missing")?;
    if pkg.argument(connector) == Some(package::ARGUMENT_PERMISSIONS) {
        api::drop_permissions(requested(request)?);
    }
    let shared = Rc::new(RefCell::new(Shared::default()));
    let _page: Box<web::Page>; // vm より後に捨てる（先に宣言したものほど後に捨てられる）
    let mut vm = Box::new(Vm::new(HEAP));
    vm.set_discard(|p, n| {
        kingy::discard(p as usize, n);
    });
    _page = web::Page::new(&mut vm, engine::parse(b""), Box::new(Host(shared.clone())));
    i3engine_js::builtins::date::set_now(crate::live::wall_ms); // 既定は 0（1970 年）
    web::Page::set_url(&mut vm, &format!("file:///apps/{name}/{entry}")); // 画面と同じ場所にする（crypto.subtle は安全な場所でだけ使える）
    api::install(&mut vm, &format!("apps/{name}/"), false);
    let id = load(&mut vm, &pkg, entry, &mut BTreeMap::new())?;
    vm.module_link(id)?;
    vm.module_evaluate(id)?;
    let handler = api::connector_fn(&vm, connector).ok_or_else(|| format!("{entry} does not register the connector '{connector}' (kingy.connector)"))?;
    let glue = vm.eval_script(
        "(h, r, done) => Promise.resolve().then(() => h(r)).then(v => done(typeof v === 'string' ? v : JSON.stringify(v) ?? ''), e => done('error: ' + (e instanceof Error ? e.name + ': ' + e.message : String(e))))",
        "kingy",
    )?;
    vm.roots.push(glue);
    let request = vm.new_str(&String::from_utf8_lossy(request));
    vm.roots.push(request);
    let done = i3engine_js::builtins::native(&mut vm, "done", 1, done);
    vm.roots.push(done);
    let r = vm.call(glue, Value::UNDEFINED, &[handler, request, done]);
    vm.roots.truncate(vm.roots.len() - 3);
    if let Err(e) = r {
        return Err(vm.error_text(e));
    }
    vm.run_jobs();
    // 通信・タイマー・kingy.ai の返事を待つ
    let deadline = kingy::ticks() + TIME_LIMIT_SECS * kingy::ticks_per_second();
    while unsafe { (*DONE.0.get()).is_none() } && pump(&mut vm, &shared) {
        if kingy::ticks() >= deadline {
            return Err(format!("the connector '{connector}' did not finish in {TIME_LIMIT_SECS} s"));
        }
        let _ = kingy::get_key_code();
        crate::live::sleep(rest(&vm, &shared));
    }
    if let Some(s) = unsafe { (*DONE.0.get()).take() } {
        return Ok(s);
    }
    let e = shared.borrow().errors.first().cloned();
    Err(e.unwrap_or_else(|| format!("the connector '{connector}' did not finish")))
}

// 次に pump が要るまでの時間（ms）
fn rest(vm: &Vm, shared: &Rc<RefCell<Shared>>) -> f64 {
    let net = shared.borrow().streams.as_ref().map_or(f64::INFINITY, Streams::rest);
    let timer = web::Page::next_deadline(vm).map_or(f64::INFINITY, |due| due - now_ms());
    net.min(timer).min(crate::ai::rest())
}

// 届いたものを JS に渡し、時刻が来たタイマーを動かす。まだ待つものがあれば true
fn pump(vm: &mut Vm, shared: &Rc<RefCell<Shared>>) -> bool {
    let ai = crate::ai::pump(vm);
    let deliveries = shared.borrow_mut().streams.as_mut().map(|s| s.poll()).unwrap_or_default();
    for (id, delivery) in deliveries {
        match delivery {
            Delivery::Head { status, text, headers, url, tainting, .. } => web::net::net_response(vm, id, status, &text, &headers, &url, tainting),
            Delivery::Data(bytes) => web::net::net_data(vm, id, &bytes),
            Delivery::Done(error) => web::net::net_done(vm, id, error.as_deref()),
        }
    }
    web::Page::run_timers(vm);
    let net = shared.borrow().streams.as_ref().is_some_and(Streams::busy);
    ai || net || web::Page::next_deadline(vm).is_some()
}
