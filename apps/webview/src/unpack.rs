// kingy.unpack: アプリのパッケージ（.kpkg。crates/kpkg）を入れる
//
// packageInfo(path) → JSON { name, size, files, need, free }（全体の大きさ、データの数、入れるのに要る空きと今の空き（バイト））。
//   読めない・形が正しくないなら null
// unpack(path, onDone, onProgress): onDone に null（入れた）か、入れられなかった理由を渡す:
//   package（形が正しくない）・space（空きが足りない）・cancelled（ユーザーが断った）・memory・read・write
//   空きは書く前に確かめ、足りなければ何も書かない
//   アプリはカーネルがユーザーに確かめてから apps/<名前> に置く。断られたらデータは書かない
//   データは appdata/<名前>/ の中にだけ書く。前に入れたファイルで、今度のパッケージにないものは消す
//   入れたファイルの一覧は appdata/<名前>/.kpkg に書く（. で始まるパスはパッケージに入らない）
//   onProgress には、読んだバイト数と全体のバイト数を渡す
use crate::api::{Static, require};
use crate::live::now_ms;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use i3engine_js::{R, Value, Vm, builtins};
use web::binding::str_arg;

const DATA_DIR: &str = "appdata";
const LIST: &str = ".kpkg";
const CHUNK: usize = 1 << 20; // 1 回に読む大きさ
const STEP_MS: f64 = 16.0; // 1 回の pump で読み続ける時間（画面を止めないため）
const REPORT_MS: f64 = 100.0; // 進み具合を伝える間隔
const CLUSTER: usize = 32 << 10; // 空きを見積もるときの、ファイルが使う単位（FAT のクラスタより大きく取る）

struct File {
    path: String,
    offset: usize,
    size: usize,
}

struct Package {
    source: String,
    name: String,
    app: File,
    files: Vec<File>,
}

struct Pending {
    package: Package,
    step: Step,
    done: usize, // persistent の番号
    progress: usize,
    read: usize,
    reported: f64,
}

enum Step {
    // カーネルは前のウィンドウからしか確認を出さないので、前に戻るまで待つ
    Confirm,
    Data { index: usize, data: Vec<u8>, old: Vec<String> },
}

enum Report {
    Nothing,
    Progress,
    Done(Option<&'static str>),
}

static PENDING: Static<Option<Pending>> = Static(UnsafeCell::new(None));

// path の offset から buf をすべて埋める
fn read_exact(path: &str, offset: usize, buf: &mut [u8]) -> Result<(), &'static str> {
    let mut done = 0;
    while done < buf.len() {
        match kingy::read_file_at(path, offset + done, &mut buf[done..]) {
            Some(len) if len > 0 => done += len,
            _ => return Err("read"),
        }
    }
    Ok(())
}

fn buffer(size: usize) -> Result<Vec<u8>, &'static str> {
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| "memory")?;
    data.resize(size, 0);
    Ok(data)
}

// 表を読んで確かめる
fn load(source: &str) -> Result<Package, &'static str> {
    let mut head = [0; kpkg::HEAD_SIZE];
    read_exact(source, 0, &mut head).map_err(|_| "package")?;
    let mut table = buffer(kpkg::table_size(&head).map_err(|_| "package")?)?;
    read_exact(source, 0, &mut table).map_err(|_| "package")?;
    let package = kpkg::parse(&table).map_err(|_| "package")?;
    if kingy::read_file(source, &mut []) != Some(package.size as usize) {
        return Err("package");
    }
    let file = |entry: &kpkg::Entry| File { path: String::from(entry.path), offset: entry.offset as usize, size: entry.size as usize };
    Ok(Package {
        source: String::from(source),
        name: String::from(package.name),
        app: file(package.app()),
        files: package.data().map(file).collect(),
    })
}

impl Package {
    fn total(&self) -> usize {
        self.app.size + self.files.iter().map(|file| file.size).sum::<usize>()
    }

    fn dir(&self) -> String {
        format!("{DATA_DIR}/{}", self.name)
    }

    // 入れるのに要る空き。置き換えるファイルの分は引く
    fn need(&self) -> u64 {
        let size = |path: &str| kingy::read_file(path, &mut []).unwrap_or(0);
        let used = |len: usize| len.div_ceil(CLUSTER) as u64 * CLUSTER as u64;
        let dir = self.dir();
        let files = self.files.iter().map(|file| (format!("{dir}/{}", file.path), file.size));
        let all = core::iter::once((format!("apps/{}", self.name), self.app.size)).chain(files);
        let (new, old) = all.fold((0, 0), |(new, old), (path, len)| (new + used(len), old + used(size(&path))));
        new.saturating_sub(old) + CLUSTER as u64 * 2 // フォルダと一覧の分
    }
}

// 今の空き（バイト）
fn free() -> Option<u64> {
    kingy::disk_usage().map(|(used, total)| total.saturating_sub(used))
}

fn package_info(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let Ok(package) = load(&path) else { return Ok(Value::NULL) };
    let free = free().map_or(String::from("null"), |free| format!("{free}"));
    let json = format!("{{\"name\":\"{}\",\"size\":{},\"files\":{},\"need\":{},\"free\":{free}}}", package.name, package.total(), package.files.len(), package.need());
    Ok(vm.new_str(&json))
}

fn unpack(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    require(vm, kingy::Permission::Write)?;
    let path = str_arg(vm, args, 0)?;
    let (done, progress) = (builtins::arg(args, 1), builtins::arg(args, 2));
    if !vm.is_callable(done) || !vm.is_callable(progress) {
        return Err(vm.type_error("kingy.unpack: onDone and onProgress must be functions"));
    }
    if PENDING.get().is_some() {
        return Err(vm.type_error("kingy.unpack: already unpacking"));
    }
    let package = match load(&path) {
        Ok(package) => package,
        Err(reason) => {
            let reason = vm.new_str(reason);
            web::window::call_callback(vm, done, &[reason]);
            return Ok(Value::UNDEFINED);
        }
    };
    let (done, progress) = (vm.persist(done), vm.persist(progress));
    *PENDING.get() = Some(Pending { package, step: Step::Confirm, done, progress, read: 0, reported: 0.0 });
    Ok(Value::UNDEFINED)
}

// 頼まれたインストールを進める
pub fn pump(vm: &mut Vm) {
    let Some(pending) = PENDING.get() else { return };
    let report = pending.advance().unwrap_or_else(|reason| Report::Done(Some(reason)));
    match report {
        Report::Nothing => {}
        Report::Progress => {
            let f = vm.persistent[pending.progress];
            let (read, total) = (vm.number(pending.read as f64), vm.number(pending.package.total() as f64));
            web::window::call_callback(vm, f, &[read, total]);
        }
        Report::Done(reason) => {
            let (done, progress) = (pending.done, pending.progress);
            *PENDING.get() = None;
            let f = vm.persistent[done];
            vm.roots.push(f);
            let reason = match reason {
                Some(reason) => vm.new_str(reason),
                None => Value::NULL,
            };
            web::window::call_callback(vm, f, &[reason]);
            vm.roots.pop();
            vm.release(done);
            vm.release(progress);
        }
    }
}

// 次に pump が要るまでの時間（ms）
pub fn rest() -> f64 {
    match PENDING.get() {
        Some(Pending { step: Step::Data { .. }, .. }) => 0.0,
        _ => f64::INFINITY, // 前のウィンドウに戻ったら、カーネルが起こす
    }
}

impl Pending {
    fn advance(&mut self) -> Result<Report, &'static str> {
        match &mut self.step {
            Step::Confirm if !kingy::focused() => Ok(Report::Nothing),
            Step::Confirm => {
                if free().is_some_and(|free| free < self.package.need()) {
                    return Err("space");
                }
                let app = &self.package.app;
                let mut data = buffer(app.size)?;
                read_exact(&self.package.source, app.offset, &mut data)?;
                if !kpkg::is_app(&data) {
                    return Err("package");
                }
                kingy::install_app(&self.package.name, &data).ok_or("cancelled")?;
                self.read = app.size;
                let dir = self.package.dir();
                let _ = kingy::create_dir(DATA_DIR);
                let _ = kingy::create_dir(&dir);
                let old = read_list(&format!("{dir}/{LIST}"));
                self.step = Step::Data { index: 0, data: Vec::new(), old };
                Ok(Report::Progress)
            }
            Step::Data { index, data, old } => {
                let start = now_ms();
                let dir = self.package.dir();
                while let Some(file) = self.package.files.get(*index) {
                    if data.capacity() == 0 && file.size > 0 {
                        data.try_reserve_exact(file.size).map_err(|_| "memory")?;
                    }
                    if data.len() < file.size {
                        let len = (file.size - data.len()).min(CHUNK);
                        let at = data.len();
                        data.resize(at + len, 0);
                        read_exact(&self.package.source, file.offset + at, &mut data[at..])?;
                        self.read += len;
                    }
                    if data.len() == file.size {
                        let path = format!("{dir}/{}", file.path);
                        create_parents(&dir, &file.path);
                        kingy::write_file(&path, data).ok_or("write")?;
                        *data = Vec::new();
                        *index += 1;
                    }
                    if now_ms() - start >= STEP_MS {
                        break;
                    }
                }
                if *index < self.package.files.len() {
                    if now_ms() - self.reported < REPORT_MS {
                        return Ok(Report::Nothing);
                    }
                    self.reported = now_ms();
                    return Ok(Report::Progress);
                }
                // 前に入れて、今度はないものを消す（FAT は大文字と小文字を区別しない）
                for path in old.iter() {
                    if !self.package.files.iter().any(|file| file.path.eq_ignore_ascii_case(path)) {
                        let _ = kingy::delete(&format!("{dir}/{path}"));
                    }
                }
                let list: Vec<&str> = self.package.files.iter().map(|file| file.path.as_str()).collect();
                kingy::write_file(&format!("{dir}/{LIST}"), list.join("\n").as_bytes()).ok_or("write")?;
                Ok(Report::Done(None))
            }
        }
    }
}

// 前に入れたファイルの一覧。正しいパスだけを使う
fn read_list(path: &str) -> Vec<String> {
    let Some(size) = kingy::read_file(path, &mut []) else { return Vec::new() };
    let Ok(mut data) = buffer(size) else { return Vec::new() };
    if kingy::read_file(path, &mut data).is_none() {
        return Vec::new();
    }
    String::from_utf8_lossy(&data).lines().filter(|line| kpkg::valid_path(line)).map(String::from).collect()
}

// dir/path の途中のフォルダを作る（あればそのまま）
fn create_parents(dir: &str, path: &str) {
    for (at, _) in path.match_indices('/') {
        let _ = kingy::create_dir(&format!("{dir}/{}", &path[..at]));
    }
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "packageInfo", 1, package_info);
    builtins::method(vm, natives, "unpack", 3, unpack);
}
