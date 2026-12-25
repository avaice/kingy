use crate::{disk, fat32::{self, Entry, Fat32}, font, graphics::{self, color}, keyboard::Key, language, memory, process, system_ui, user};

const MAX_APPS: usize = 48; // apps/ から読む数
const APP_NAME_MAX: usize = 96; // apps/ のファイルの名前の長さ。これより長いものはアプリとして扱わない

// apps/ のファイル。名前が空なら、消えたアプリの場所
#[derive(Clone, Copy)]
struct App {
    name: [u8; APP_NAME_MAX],
    name_len: usize,
    entry: Entry,
}

impl App {
    const EMPTY: App = App { name: [0; APP_NAME_MAX], name_len: 0, entry: Entry::EMPTY };

    fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

static mut FS: Option<Fat32> = None;
static mut APPS_DIR: Entry = Entry::EMPTY;
static mut APPS: [App; MAX_APPS] = [App::EMPTY; MAX_APPS];
type Headers = [[u8; user::HEADER_SIZE]; MAX_APPS];
static mut HEADERS: usize = 0; // 名前とアイコンを出すために控えた、アプリの先頭（Headers の大きさ。カーネルに置くと大きすぎるので借りる）
type FileTypes = [[u8; user::FILE_TYPES_SIZE]; MAX_APPS];
static mut FILE_TYPES: usize = 0; // アプリが開けるファイルの拡張子（FileTypes の大きさ。残りは 0。カーネルに置くと大きすぎるので借りる）
static mut COUNT: usize = 0;
static mut DIRTY: bool = false; // apps/ のファイルが書き換えられた。次の refresh で一覧を読み直す
const MAX_TOOLS: usize = 64; // AI のツールにできるコネクタの数
const TABLE_CONNECTORS: usize = 32; // 1つのアプリから見るコネクタの数
type Tools = [[u8; user::TOOL_SIZE]; MAX_TOOLS];
static mut TOOLS: usize = 0; // 説明のあるコネクタ（Tools の大きさ。カーネルに置くと大きすぎるので借りる）
static mut TOOL_COUNT: usize = 0;
type Table = [u8; user::HEADER_SIZE + TABLE_CONNECTORS * user::CONNECTOR_SIZE];
static mut TABLE: usize = 0; // アプリの先頭（ヘッダとコネクタの表）を読む場所（Table の大きさ。カーネルに置くと大きすぎるので借りる）
static mut ERROR: &[u8] = b""; // ダイアログに出しているエラー（空なら出していない）
static mut BOOT_FAILED: bool = false; // 起動したディスクが読めなかった（画面の上にログを出す）
static mut BINARY: usize = 0; // 読み込んだアプリを置く場所（APP_SIZE の大きさ。カーネルに置くと大きすぎるので借りる）

// HTML アプリの中身を動かすアプリ（user::WEB_RUNTIME）。開くたびに読み直さないように残しておき、読み取り専用の部分はタスクどうしで共有する
#[derive(Clone, Copy)]
struct Runtime {
    addr: usize,  // 続いたページの先頭
    len: usize,
    users: usize, // 共有して写しているタスクの数
    stale: bool,  // ディスクの webapp が書き換えられた。使うタスクがいなくなったら捨てる
}
static mut RUNTIME: Option<Runtime> = None;

// USB メモリの apps/ からアプリの一覧を読む
pub fn init() -> Option<Fat32> {
    let headers = size_of::<Headers>().div_ceil(memory::PAGE_SIZE);
    let tools = size_of::<Tools>().div_ceil(memory::PAGE_SIZE);
    let table = size_of::<Table>().div_ceil(memory::PAGE_SIZE);
    let types = size_of::<FileTypes>().div_ceil(memory::PAGE_SIZE);
    match (memory::alloc_contiguous(user::APP_SIZE / memory::PAGE_SIZE), memory::alloc_contiguous(headers), memory::alloc_contiguous(tools), memory::alloc_contiguous(table), memory::alloc_contiguous(types)) {
        (Some(binary), Some(headers), Some(tools), Some(table), Some(types)) => unsafe {
            BINARY = binary;
            HEADERS = headers;
            TOOLS = tools;
            TABLE = table;
            FILE_TYPES = types;
        },
        _ => {
            unsafe { ERROR = b"out of memory" };
            return None;
        }
    }

    system_ui::boot_status(b"Looking for the boot disk");
    let fs = match disk::init().and_then(|()| fat32::mount(0).ok_or(b"FAT32 not found".as_slice())) {
        Ok(fs) => fs,
        Err(error) => {
            log_error(error);
            unsafe {
                ERROR = error;
                BOOT_FAILED = true;
            }
            return None;
        }
    };
    if let Err(error) = load_list(fs) {
        unsafe { ERROR = error };
    }
    Some(fs)
}

fn load_list(fs: Fat32) -> Result<(), &'static [u8]> {
    crate::update::load_app_signature(&fs);
    system_ui::boot_status(b"Loading apps");
    scan(&fs)
}

// apps/ を読んで一覧を作る。すでにある一覧は、動いているタスクが番号で持っているので、残るアプリの番号は変えない
// （消えたアプリの場所は空け、新しいアプリは後ろに足す）
fn scan(fs: &Fat32) -> Result<(), &'static [u8]> {
    let dir = fs.find(&fs.root(), b"apps").filter(|e| e.dir).ok_or(b"apps/ not found".as_slice())?;
    let mut found = [App::EMPTY; MAX_APPS];
    let mut found_count = 0;
    fs.read_dir(&dir, |name, entry| {
        if !entry.dir && name.len() <= APP_NAME_MAX {
            let app = &mut found[found_count];
            app.name[..name.len()].copy_from_slice(name);
            app.name_len = name.len();
            app.entry = *entry;
            found_count += 1;
        }
        found_count < MAX_APPS
    })
    .ok_or(b"read error".as_slice())?;
    let apps = unsafe { &mut *(&raw mut APPS) };
    let mut count = unsafe { COUNT };
    let mut used = [false; MAX_APPS];
    for app in apps[..count].iter_mut() {
        match found[..found_count].iter().position(|e| e.name() == app.name() && !app.name().is_empty()) {
            Some(at) => {
                *app = found[at];
                used[at] = true;
            }
            None => *app = App::EMPTY,
        }
    }
    for (new, _) in found[..found_count].iter().zip(&used).filter(|(_, used)| !**used) {
        if count < MAX_APPS {
            apps[count] = *new;
            count += 1;
        } else if let Some(free) = apps.iter_mut().find(|app| app.name().is_empty()) {
            *free = *new;
        }
    }
    for (app, header) in apps[..count].iter().zip(headers()) {
        if app.name().is_empty() || fs.read_into(&app.entry, header).is_none() || !user::has_header(header) {
            header.fill(0); // 名前もアイコンもないものとして扱う
        }
    }
    let types = unsafe { &mut *(FILE_TYPES as *mut FileTypes) };
    for ((app, header), types) in apps[..count].iter().zip(headers()).zip(types) {
        types.fill(0);
        if let Some((at, len)) = user::file_types(header) {
            if fs.read_at(&app.entry, at, &mut types[..len]) != Some(len) {
                types.fill(0);
            }
        }
    }
    // 説明のあるコネクタを控える（AI のツールの一覧になる）
    let (tools, table) = unsafe { (&mut *(TOOLS as *mut Tools), &mut *(TABLE as *mut Table)) };
    let mut tool_count = 0;
    for (app, header) in apps[..count].iter().zip(headers()) {
        if header[6] == 0 || fs.read_into(&app.entry, table).is_none() {
            continue;
        }
        user::tools(table, app.name(), |tool| {
            if tool_count < MAX_TOOLS {
                tools[tool_count] = *tool;
                tool_count += 1;
            }
            tool_count < MAX_TOOLS
        });
    }
    unsafe {
        TOOL_COUNT = tool_count;
        COUNT = count;
        APPS_DIR = dir;
        FS = Some(*fs);
        DIRTY = false;
    }
    Ok(())
}

// apps/ が書き換えられていたら、一覧を読み直す
pub fn refresh() {
    if !unsafe { DIRTY } {
        return;
    }
    let Some(fs) = fs().copied() else { return };
    disk::locked(|| {
        let _ = scan(&fs);
    });
}

// 説明のあるコネクタ（AI のツールにできるもの）の記録
pub fn tools() -> &'static [[u8; user::TOOL_SIZE]] {
    if unsafe { TOOLS } == 0 {
        return &[];
    }
    unsafe { &(&*(TOOLS as *const Tools))[..TOOL_COUNT] }
}

pub fn fs() -> Option<&'static Fat32> {
    unsafe { (*(&raw const FS)).as_ref() }
}

fn headers() -> &'static mut Headers {
    unsafe { &mut *(HEADERS as *mut Headers) } // 一覧があるのは、借りられたときだけ（len() が 0 でなければ）
}

pub fn len() -> usize {
    unsafe { COUNT }
}

// app 番目の名前
pub fn name(app: usize) -> &'static [u8] {
    if app < len() {
        unsafe { (*(&raw const APPS))[app].name() }
    } else {
        b"?"
    }
}

// name が一覧の何番目か。一覧に入りきらなかったアプリは None
pub fn index(name: &[u8]) -> Option<usize> {
    (0..len()).find(|&app| self::name(app) == name)
}

fn header(app: usize) -> Option<&'static [u8; user::HEADER_SIZE]> {
    (app < len()).then(|| &headers()[app])
}

// 画面に出す名前。アプリのヘッダに名前がなければ、ファイルの名前
pub fn title(app: usize) -> &'static [u8] {
    header(app).map(user::title).filter(|title| !title.is_empty()).unwrap_or(name(app))
}

// ユーザーがウィンドウの大きさを変えられるか
pub fn resizable(app: usize) -> bool {
    header(app).is_none_or(user::resizable)
}

// ウィンドウの中身の (最小), (最大) の大きさ。0 は決めない
pub fn size_limits(app: usize) -> ((usize, usize), (usize, usize)) {
    header(app).map_or(((0, 0), (0, 0)), user::size_limits)
}

// アプリの一覧に出すか
pub fn visible(app: usize) -> bool {
    header(app).is_some_and(user::visible)
}

// extension（小文字）のファイルを開けると、アプリのヘッダに書いてあるか
pub fn opens(app: usize, extension: &[u8]) -> bool {
    app < len() && !extension.is_empty() && unsafe { &(&*(FILE_TYPES as *const FileTypes))[app] }.split(|&b| b == b'\n' || b == 0).any(|name| name == extension)
}

// 高さ height の行に字を描くときの、行の上端からの位置
fn text_y(height: usize) -> usize {
    (height - font::LINE) / 2 + 5
}

// ホームに、出しているエラーのダイアログを描く
pub fn draw() {
    let error = unsafe { ERROR };
    if !error.is_empty() {
        if unsafe { BOOT_FAILED } {
            draw_log();
        }
        draw_dialog(error);
    }
}

// 画面の上に、ログの最後の数行を出す（起動したディスクが読めなかったとき、実機で原因を調べられるように）
pub fn draw_log() {
    const LINES: usize = 16;
    const LINE: usize = 20;
    static mut COPY: [u8; 4096] = [0; 4096];
    let copy = unsafe { &mut *(&raw mut COPY) };
    let (_, len) = crate::log::read(crate::log::written().saturating_sub(copy.len()), copy);
    let lines = copy[..len].split(|&c| c == b'\n').filter(|line| !line.is_empty());
    let skip = lines.clone().count().saturating_sub(LINES);
    graphics::rect(0, 0, graphics::width(), LINES * LINE + 16, color::BLACK);
    for (i, line) in lines.skip(skip).enumerate() {
        font::draw_small_text(16, 8 + i * LINE, line, color::WHITE);
    }
}

// エラーを、画面の中央のダイアログで出す
fn draw_dialog(error: &[u8]) {
    const PADDING: usize = 16;
    const BUTTON: (usize, usize) = (96, 36);
    let w = (font::text_width(error) + 2 * PADDING).max(240);
    let h = font::LINE + BUTTON.1 + 3 * PADDING;
    let (x, y) = (graphics::width().saturating_sub(w) / 2, graphics::height().saturating_sub(h) / 2);
    graphics::rect(x.saturating_sub(4), y.saturating_sub(4), w + 8, h + 8, color::BLACK);
    graphics::rect(x, y, w, h, color::RED);
    font::draw_text(x + PADDING, y + PADDING, error, color::WHITE);

    let (button_x, button_y) = (x + w - PADDING - BUTTON.0, y + h - PADDING - BUTTON.1);
    graphics::rect(button_x, button_y, BUTTON.0, BUTTON.1, color::WHITE);
    font::draw_text(button_x + (BUTTON.0 - font::text_width(b"OK")) / 2, button_y + text_y(BUTTON.1), b"OK", color::BLACK);
}

pub fn out_of_memory() {
    fail(language::text(b"Out of memory", "メモリ不足です".as_bytes()));
}

fn log_error(error: &[u8]) {
    crate::log::line(&[crate::log::Part::Text(b"home: "), crate::log::Part::Text(error)]);
}

fn fail(error: &'static [u8]) {
    log_error(error);
    unsafe { ERROR = error };
    if !process::at_home() {
        process::show_home(); // ホームを描き直すときに、ダイアログも描く
    } else if !system_ui::is_crushed() {
        draw_dialog(error);
    }
}

// ホームのキー。ダイアログを出している間は、閉じるキーだけ受け付ける
pub fn key(key: Key) {
    if !unsafe { ERROR }.is_empty() && matches!(key, Key::Enter | Key::Escape) {
        unsafe { ERROR = b"" };
        system_ui::draw_home();
    }
}

// QEMU のテスト用に、名前で指したアプリを引数つきで開く
pub fn autorun(name: &[u8], argument: &[u8]) {
    match index(name) {
        Some(app) => launch(app, argument),
        None => crate::log::line(&[crate::log::Part::Text(b"autorun: no app "), crate::log::Part::Text(name)]),
    }
}

pub fn launch(app: usize, argument: &[u8]) {
    let Some((binary, permissions)) = load(name(app)) else {
        return fail(disk::error().unwrap_or(b"read error"));
    };
    let Some(entry) = user::entry(binary) else {
        return fail(b"bad header");
    };
    if process::spawn(app, binary, entry, permissions, argument) {
        crate::log::line(&[crate::log::Part::Text(b"open "), crate::log::Part::Text(name(app))]);
    }
}

// シェルとして起動するアプリ。カーネルだけが起動する
pub const DESKTOP: &[u8] = b"desktop";

// デスクトップのアプリを起動する。起動できなければ false
pub fn open_desktop() -> bool {
    let Some(app) = index(DESKTOP) else { return false };
    let Some((binary, permissions)) = load(DESKTOP) else { return false };
    let Some(entry) = user::entry(binary) else { return false };
    process::spawn_desktop(app, binary, entry, permissions)
}

// エラーのダイアログを出している
pub fn has_error() -> bool {
    !unsafe { ERROR }.is_empty()
}

// apps/ の name を、画面として動かすために読み込む。(動かすアプリ, 持たせる権限)。
// HTML アプリのパッケージなら、権限はパッケージのもので、動かすのは中身を動かすアプリ（user::WEB_RUNTIME）
// 署名の合う更新アプリ（パッケージとランタイムの組）なら、更新の権限も付ける
pub fn load(name: &[u8]) -> Option<(&'static [u8], u8)> {
    let binary = read(name)?;
    let permissions = user::permissions(binary); // read はひとつの場所に読むので、ランタイムを読む前に取る
    if !user::is_web(binary) {
        return Some((binary, permissions));
    }
    let updater = crate::update::updater_digest(name, binary);
    let runtime = runtime()?;
    let update = updater.is_some_and(|package| crate::update::is_updater(&package, runtime));
    Some((runtime, if update { permissions | user::UPDATE } else { permissions }))
}

// user::WEB_RUNTIME の中身。残しておけなければ、read と同じ場所に読む
pub fn runtime() -> Option<&'static [u8]> {
    let runtime = unsafe { &mut *(&raw mut RUNTIME) };
    match runtime {
        Some(r) if !r.stale => return Some(unsafe { core::slice::from_raw_parts(r.addr as *const u8, r.len) }),
        Some(_) => return read(user::WEB_RUNTIME), // 古いものを使うタスクが残っている間は、新しいものを残さない
        None => {}
    }
    let kept = disk::locked(|| {
        let fs = fs()?;
        let entry = fs.find(unsafe { &*(&raw const APPS_DIR) }, user::WEB_RUNTIME).filter(|e| !e.dir && e.size as usize <= user::APP_SIZE)?;
        let len = entry.size as usize;
        let addr = memory::alloc_contiguous(len.div_ceil(memory::PAGE_SIZE).max(1))?;
        if fs.read_file(&entry, unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len) }).is_none() {
            free_pages(addr, len);
            return None;
        }
        Some(Runtime { addr, len, users: 0, stale: false })
    });
    match kept {
        Some(r) => {
            *runtime = Some(r);
            Some(unsafe { core::slice::from_raw_parts(r.addr as *const u8, r.len) })
        }
        None => read(user::WEB_RUNTIME),
    }
}

// binary が残しておいた user::WEB_RUNTIME なら、使うタスクを1つ数えて、共有してよい大きさを返す（ほかは 0）
pub fn attach(binary: &[u8]) -> usize {
    let Some(r) = unsafe { &mut *(&raw mut RUNTIME) }.as_mut().filter(|r| r.addr == binary.as_ptr() as usize) else {
        return 0;
    };
    let shared = user::shared_size(binary);
    if shared > 0 {
        r.users += 1;
    }
    shared
}

// attach したタスクが終わった
pub fn detach() {
    let runtime = unsafe { &mut *(&raw mut RUNTIME) };
    if let Some(r) = runtime.as_mut() {
        r.users -= 1;
        if r.stale && r.users == 0 {
            free_pages(r.addr, r.len);
            *runtime = None;
        }
    }
}

// path が内蔵ドライブの apps/ か、その中か
pub fn in_apps(fs: &Fat32, path: &[u8]) -> bool {
    fs.dev() == 0 && fs.is_within(path, unsafe { &*(&raw const APPS_DIR) })
}

// アプリが path を書き換えた。それが user::WEB_RUNTIME なら、残しておいたものを使わない
pub fn written(fs: &Fat32, path: &[u8]) {
    if fs.dev() == 0 && fs.is_in(path, unsafe { &*(&raw const APPS_DIR) }) {
        unsafe { DIRTY = true };
    }
    let runtime = unsafe { &mut *(&raw mut RUNTIME) };
    let Some(r) = runtime.as_mut() else {
        return;
    };
    if fs.dev() != 0 || !fs.points_to(path, unsafe { &*(&raw const APPS_DIR) }, user::WEB_RUNTIME) {
        return;
    }
    if r.users == 0 {
        free_pages(r.addr, r.len);
        *runtime = None;
    } else {
        r.stale = true;
    }
}

fn free_pages(addr: usize, len: usize) {
    for page in 0..len.div_ceil(memory::PAGE_SIZE).max(1) {
        memory::free(addr + page * memory::PAGE_SIZE);
    }
}

// apps/ の name を読み込む。中身は、次に読み込むか割り込みを受け付けるまで使える
pub fn read(name: &[u8]) -> Option<&'static [u8]> {
    if unsafe { BINARY } == 0 {
        return None; // 置き場所を借りられなかった
    }
    let binary = unsafe { core::slice::from_raw_parts_mut(BINARY as *mut u8, user::APP_SIZE) };
    let size = disk::locked(|| {
        let fs = fs()?;
        let entry = fs.find(unsafe { &*(&raw const APPS_DIR) }, name).filter(|e| !e.dir)?; // 一覧を作ってから、アプリに書き換えられているかもしれない
        fs.read_file(&entry, binary)
    })?;
    Some(&binary[..size])
}
