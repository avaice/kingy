// HTML アプリのコネクタ。パッケージの connectors.ts（か .js）を画面なしでモジュールとして動かし、
// kingy.connector で登録された関数を呼ぶ。戻り値（Promise なら終わった値）が返事。文字列でなければ JSON にする
use crate::api;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use i3engine_js::{R, Value, Vm};
use package::Package;

const HEAP: usize = 16 << 20;

struct Host(Rc<RefCell<Vec<String>>>);

impl i3engine_js::Host for Host {
    fn uncaught(&mut self, message: &str) {
        self.0.borrow_mut().push(String::from(message));
    }
    fn console(&mut self, _level: u8, _message: &str) {}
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
    let errors = Rc::new(RefCell::new(Vec::new()));
    let mut vm = Vm::new(HEAP);
    vm.host = Some(Box::new(Host(errors.clone())));
    unsafe { i3engine_js::builtins::date::NOW = crate::live::wall_ms }; // 既定は 0（1970 年）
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
    // kingy.ai の返事を待つ
    while unsafe { (*DONE.0.get()).is_none() } && crate::ai::pump(&mut vm) {
        let _ = kingy::get_key_code(); // 他のタスクに順番を譲る
    }
    if let Some(s) = unsafe { (*DONE.0.get()).take() } {
        return Ok(s);
    }
    let e = errors.borrow().first().cloned();
    Err(e.unwrap_or_else(|| format!("the connector '{connector}' did not finish")))
}
