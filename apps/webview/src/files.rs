// ページのためのファイルの読み書きと、ウィンドウごとに覚えておくもの（cookie、HSTS、sessionStorage）。
// 子のタスクは、最初のページを開く前にファイルの権限を手放し（confine）、決まった用だけを親に頼む。親は Desk で受ける
use alloc::collections::{BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{RefCell, UnsafeCell};
use kingy::Permission;
use web::media::Autoplay;
use web::security::Storage;

use crate::api::{self, Static, allowed};
use crate::cookie::{self, Scope};
use crate::download;
use crate::hsts;
use crate::net::{self, Url};
use crate::page::message;
use crate::session::{self, Items, Sessions};
use crate::sites::{self, Site};
use crate::wire::{self, Fields, Reader};

const STORAGE_DIR: &str = "system/storage";
const INDEX: &str = "index.txt"; // STORAGE_DIR の一覧
// localStorage の上限。1 つの出どころの上限は、エンジンが見る
const SITE_MAX: usize = 16 << 20; // 1 つのサイト
const STORAGE_MAX: usize = 256 << 20; // 全体（iframe の分を除く）
const STORED_MAX: usize = 1000; // ファイルの数
const SITE_FILES: usize = 50; // 1 つのサイトの、ファイルの数
const FRAME_MAX: usize = 1 << 20; // 別のサイトの中の iframe だけが使ったサイト 1 つ
const FRAMES_MAX: usize = 200; // そのサイトの数
// 小さいファイルも、これだけ使うとみなす（iframe なら、ファイルの数も抑える）
const FILE_MIN: usize = 4 << 10;
const FRAME_MIN: usize = 64 << 10;
const CONSOLE: &str = "console.txt";
const OUTPUTS: usize = 4; // 1 つのページが同時に書けるファイルの数
const PLAYER: &str = "player";

// 子のタスクの用
const LOAD: u64 = 0; // 出どころ → 中身
const SAVE: u64 = 1; // 出どころ、中身（、返事が要るか → 書いたか）
const LOG: u64 = 2; // 中身
const SPACE: u64 = 3; // → 空き
const CREATE: u64 = 4; // 番号、名前 → 道すじ
const APPEND: u64 = 5; // 番号、中身
const FINISH: u64 = 6; // 番号 → 書けたか
const DISCARD: u64 = 7; // 番号
const PLAY: u64 = 8; // 道すじ → 開けたか
const SITE: u64 = 9; // サイトの名前 → 変えた権限
const CHECK: u64 = 10; // 番号 → ここまで書けたか
const FORGET: u64 = 11; // 親が forget で渡した URL のサイトのデータを消す
const COOKIE: u64 = 12; // URL、HttpOnly も要るか、範囲 → 送る cookie
const SET_COOKIE: u64 = 13; // URL、値、応答のものか、範囲
const SECURE: u64 = 14; // ホスト名 → https でつなぐか
const SET_SECURE: u64 = 15; // URL、ヘッダーの値
const SESSION_VISIT: u64 = 16; // 一番上の文書の出どころ
const SESSION_EMBED: u64 = 17; // 一番上の文書の出どころ、読み込む文書の出どころ、URL
const SESSION_LOAD: u64 = 18; // 一番上の文書の出どころ、使う文書の出どころ → 名前と値
const SESSION_SAVE: u64 = 19; // 一番上の文書の出どころ、使う文書の出どころ、名前と値
const PATH_MAX: usize = 64 << 10; // 頼みに入れる URL のパスの長さ
const CHECK_EVERY: usize = 1 << 20; // 書けたかを確かめる間隔（byte）
const OPENED: usize = 256;

// 誰がファイルを扱うか
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Own,         // このタスクが自分で
    Fresh,       // 子のタスク。まだ何も開いていない
    Page(bool), // 子のタスク。権限を手放した。true なら、手元のファイルを見せるために READ だけ残した
}

static ROLE: Static<Role> = Static(UnsafeCell::new(Role::Own));

// 手元のファイルか。アプリの中身（ホームのページなど）は、ファイルの権限がなくても読めるので除く
pub fn is_local(url: &Url) -> bool {
    url.scheme() == "file" && !net::packaged(url)
}

// 子のタスクとして動く
pub fn start_child() {
    *ROLE.get() = Role::Fresh;
}

// url を開く前に呼ぶ。子のタスクなら、url に要らない権限を手放す。もう手放していて開けなければ false
pub fn confine(url: &Url) -> bool {
    let local = is_local(url);
    match *ROLE.get() {
        Role::Own => true,
        Role::Fresh => {
            let dropped = Permission::Write as u8 | if local { 0 } else { Permission::Read as u8 };
            api::drop_permissions(kingy::permissions() & !dropped);
            *ROLE.get() = Role::Page(local);
            true
        }
        Role::Page(now) => now == local || !local && !matches!(url.scheme(), "http" | "https"),
    }
}

// このタスクが自分で覚えておくか。子のタスクは、親に頼む
pub fn own() -> bool {
    *ROLE.get() == Role::Own
}

fn order(kind: u64) -> Fields {
    let mut fields = Fields::default();
    fields.number(kind);
    fields
}

fn tell(fields: &Fields) {
    wire::tell(message::FILE, &fields.0);
}

fn ask(fields: &Fields) -> Vec<u8> {
    wire::ask(message::FILE, &fields.0)
}

// 出どころのファイルの名前。使えない文字があるので、ハッシュにする
fn storage_name(origin: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in origin.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}.txt")
}

fn storage_path(name: &str) -> String {
    format!("{STORAGE_DIR}/{name}")
}

fn read(path: &str) -> Vec<u8> {
    let Some(size) = allowed(Permission::Read).then(|| kingy::read_file(path, &mut [])).flatten() else { return Vec::new() };
    if size > wire::LIMIT {
        return Vec::new(); // 子のタスクに送れない
    }
    let mut data = vec![0u8; size];
    kingy::read_file(path, &mut data).map_or(Vec::new(), |_| data)
}

// localStorage のファイル（なければ空）。frame は、別のサイトの中の iframe か
pub fn load_storage(origin: &str, frame: bool) -> Vec<u8> {
    if !own() {
        return ask(order(LOAD).text(origin).number(frame.into()));
    }
    let name = storage_name(origin);
    let data = read(&storage_path(&name));
    if !frame && !data.is_empty() && allowed(Permission::Write) {
        touch(&name);
    }
    data
}

// data が空なら消す。大きすぎて書かなかったら false
pub fn save_storage(origin: &str, data: &[u8], frame: bool) -> bool {
    if !own() {
        // 断られることがあるときだけ、返事を待つ
        let wait = frame && data.len() > FRAME_MAX;
        let mut fields = order(SAVE);
        let order = fields.text(origin).bytes(data).number(frame.into()).number(wait.into());
        if wait {
            return !ask(order).is_empty();
        }
        tell(order);
        return true;
    }
    if !allowed(Permission::Read) || !allowed(Permission::Write) {
        return true;
    }
    let name = storage_name(origin);
    if !make_room(origin, &name, data.len(), frame) {
        return false;
    }
    let path = storage_path(&name);
    if data.is_empty() {
        kingy::delete(&path);
    } else {
        kingy::write_file(&path, data);
    }
    true
}

// url と同じサイト（http と https を分けない）のデータを消す
pub fn forget(url: &Url, sessions: &RefCell<Sessions>) {
    if !own() {
        return tell(&order(FORGET)); // 消すサイトは、親が覚えている
    }
    cookie::forget(url);
    sessions.borrow_mut().forget(url.as_str());
    let Some(site) = session::site(url.as_str()).filter(|_| allowed(Permission::Read) && allowed(Permission::Write)) else { return };
    let mut list = stored();
    let all = list.len();
    list.retain(|stored| session::host(&stored.site) != session::host(&site) || kingy::delete(&storage_path(&stored.name)).is_none());
    if list.len() < all {
        keep_list(&list);
    }
}

// url のうち、cookie と HSTS に要る所だけの URL。ホスト名は切り詰めない（別のサイトの URL になってしまう）
pub fn place(url: &Url) -> Option<String> {
    let host = url.host().filter(|host| host.len() <= session::HOST_MAX)?;
    let path = url.path();
    let path = path.get(..PATH_MAX).map_or(path, |start| &start[..start.rfind('/').map_or(0, |at| at + 1)]);
    let port = url.port().map_or(String::new(), |port| format!(":{port}"));
    Some(format!("{}://{host}{port}{path}", url.scheme()))
}

// ここから session_save までは、cookie.rs、hsts.rs、session.rs が、子のタスクで親に頼むときに使う
pub fn cookie(url: &Url, http: bool, scope: Scope) -> String {
    let Some(place) = place(url) else { return String::new() };
    let mut fields = order(COOKIE);
    let order = fields.text(&place).number(http.into()).number(scope.bits());
    if let Some((_, cookies)) = COOKIES.get().as_ref().filter(|(asked, _)| *asked == order.0) {
        return cookies.clone();
    }
    let cookies = String::from_utf8(ask(order)).unwrap_or_default();
    *COOKIES.get() = Some((fields.0, cookies.clone()));
    cookies
}

// 最後に頼んだことと、その返事。スクリプトが続けて読んでも、親を待たせない
static COOKIES: Static<Option<(Vec<u8>, String)>> = Static(UnsafeCell::new(None));

// ループの 1 周ごとに呼ぶ。ほかの子が変えた cookie も見えるようにする
pub fn refresh() {
    *COOKIES.get() = None;
}

pub fn set_cookie(url: &Url, value: &str, http: bool, scope: Scope) {
    refresh();
    if let Some(place) = place(url) {
        tell(order(SET_COOKIE).text(&place).text(value).number(http.into()).number(scope.bits()));
    }
}

pub fn secure(host: &str) -> bool {
    !ask(order(SECURE).text(host)).is_empty()
}

pub fn set_secure(url: &Url, value: &str) {
    if let Some(place) = place(url) {
        tell(order(SET_SECURE).text(&place).text(value));
    }
}

pub fn session_visit(top: &str) {
    tell(order(SESSION_VISIT).text(top));
}

pub fn session_embed(top: &str, by: &str, url: &str) {
    tell(order(SESSION_EMBED).text(top).text(by).text(url));
}

pub fn session_load(top: &str, origin: &str) -> Items {
    read_items(&mut Reader(&ask(order(SESSION_LOAD).text(top).text(origin)))).unwrap_or_default()
}

pub fn session_save(top: &str, origin: &str, items: &[(String, String)]) {
    tell(write_items(order(SESSION_SAVE).text(top).text(origin), items));
}

fn write_items<'a>(out: &'a mut Fields, items: &[(String, String)]) -> &'a mut Fields {
    for (key, value) in items {
        out.text(key).text(value);
    }
    out
}

// 覚えられない大きさなら、途中でやめて None
fn read_items(from: &mut Reader) -> Option<Items> {
    let (mut items, mut size) = (Items::new(), 0);
    while let Some(item) = from.text().zip(from.text()) {
        size += session::size(core::slice::from_ref(&item));
        if size > session::TOP_SIZE {
            return None;
        }
        items.push(item);
    }
    Some(items)
}

// localStorage のファイル 1 つ
struct Stored {
    name: String,
    size: usize,
    frame: bool, // 別のサイトの中の iframe だけが使った
    site: String,
}

// 使った順に並べた一覧（1 行に「名前 大きさ frame サイト」）。ほかのウィンドウと同時に書くと行が消えるので、一覧にないファイルは、今書かれたものとする
fn stored() -> Vec<Stored> {
    let index = read(&storage_path(INDEX));
    let mut list: Vec<Stored> = String::from_utf8_lossy(&index)
        .lines()
        .filter_map(|line| {
            let mut words = line.splitn(4, ' ');
            Some(Stored { name: words.next()?.into(), size: words.next()?.parse().ok()?, frame: words.next()? == "1", site: words.next()?.into() })
        })
        .collect();
    let mut buf = vec![0u8; 256 << 10];
    let mut missing: BTreeSet<&str> = kingy::read_dir(STORAGE_DIR, &mut buf).into_iter().flatten().filter(|entry| !entry.dir && entry.name != INDEX).map(|entry| entry.name).collect();
    list.retain(|stored| missing.remove(stored.name.as_str()));
    list.extend(missing.into_iter().map(|name| {
        let path = storage_path(name);
        Stored { name: name.into(), size: kingy::read_file(&path, &mut []).unwrap_or(0), frame: false, site: written_site(&path) }
    }));
    list
}

// localStorage のファイルの 1 行目（出どころ）のサイト
fn written_site(path: &str) -> String {
    let mut head = [0u8; 512];
    let len = kingy::read_file_at(path, 0, &mut head).unwrap_or(0).min(head.len());
    let line = head[..len].split(|&b| b == b'\n').next().unwrap_or(&[]);
    core::str::from_utf8(line).ok().and_then(session::site).unwrap_or_default()
}

fn keep_list(list: &[Stored]) {
    let text: String = list.iter().map(|stored| format!("{} {} {} {}\n", stored.name, stored.size, stored.frame as u8, stored.site)).collect();
    if kingy::write_file(&storage_path(INDEX), text.as_bytes()).is_none() {
        kingy::create_dir("system");
        kingy::create_dir(STORAGE_DIR);
        kingy::write_file(&storage_path(INDEX), text.as_bytes());
    }
}

// 開いたページが読んだものを、古いものとして消さないようにする。毎回は書かず、一覧の前の半分にあれば後ろへ移す
fn touch(name: &str) {
    let mut list = stored();
    if let Some(at) = list.iter().position(|stored| stored.name == name).filter(|&at| list[at].frame || at < list.len() / 2) {
        let found = list.remove(at);
        list.push(Stored { frame: false, ..found });
        keep_list(&list);
    }
}

// name に size byte を書く前に、一覧に入れて、上限を超える分を古いものから消す。書けなければ false。
// iframe が書いたものは、数と 1 つの大きさを別に決めておき、開いたページのものを消さないようにする
fn make_room(origin: &str, name: &str, size: usize, frame: bool) -> bool {
    let site = session::site(origin).unwrap_or_default();
    let mut list = stored();
    let old = list.iter().position(|stored| stored.name == name);
    let frame = frame && old.is_none_or(|at| list[at].frame);
    if size > if frame { FRAME_MAX } else { SITE_MAX } {
        return false;
    }
    let same = old.is_some_and(|at| at + 1 == list.len() && list[at].size == size && list[at].frame == frame);
    list.retain(|stored| stored.name != name);
    if size > 0 {
        list.push(Stored { name: name.into(), size, frame, site: site.clone() });
    }
    let mut removed = false;
    loop {
        let class = || list.iter().filter(|stored| stored.frame == frame);
        let total = |site: Option<&str>| -> usize { class().filter(|stored| site.is_none_or(|site| stored.site == site)).map(|stored| stored.size.max(if frame { FRAME_MIN } else { FILE_MIN })).sum() };
        let sites = class().map(|stored| stored.site.as_str()).collect::<BTreeSet<_>>().len();
        let files = class().filter(|stored| stored.site == site).count();
        let victim = if total(Some(&site)) > if frame { FRAME_MAX } else { SITE_MAX } || files > SITE_FILES {
            list.iter().position(|stored| stored.frame == frame && stored.site == site)
        } else if if frame { sites > FRAMES_MAX } else { total(None) > STORAGE_MAX || class().count() > STORED_MAX } {
            list.iter().position(|stored| stored.frame == frame)
        } else {
            None
        };
        let Some(victim) = victim.filter(|&at| list[at].name != name) else { break };
        kingy::delete(&storage_path(&list.remove(victim).name));
        removed = true;
    }
    if !same || removed {
        keep_list(&list);
    }
    true
}

// name のサイトの設定。親に聞けなければ、すべて断る
pub fn site(name: &str) -> Site {
    if own() {
        return sites::parse(&String::from_utf8_lossy(&read(sites::PATH)), name);
    }
    let answer = ask(order(SITE).text(name));
    let field = |at: usize| answer.get(at).copied().unwrap_or(0);
    let autoplay = match field(2) {
        1 => Autoplay::AfterActivation,
        2 => Autoplay::Allowed,
        _ => Autoplay::Blocked,
    };
    let storage = match field(3) {
        1 => Storage::FirstParty,
        2 => Storage::Allowed,
        _ => Storage::Blocked,
    };
    Site { clipboard: field(0) == 1, popups: field(1) == 1, autoplay, storage, scripts: field(4) == 1 }
}

pub fn save_console(text: &str) {
    if !own() {
        return tell(order(LOG).text(text));
    }
    if allowed(Permission::Write) && !api::previewing() {
        kingy::write_file(CONSOLE, text.as_bytes());
    }
}

// 空き（byte）。分からなければ None
pub fn free_space() -> Option<u64> {
    if !own() {
        return Reader(&ask(&order(SPACE))).number();
    }
    let (used, all) = allowed(Permission::Read).then(kingy::disk_usage).flatten()?;
    Some(all.saturating_sub(used))
}

// downloads/ に書いているファイル。finish するまでに捨てれば、消える
pub struct Output {
    id: Option<u64>, // 親に頼んでいるときの番号
    pub path: String,
    failed: bool,
    done: bool,
    unchecked: usize, // 書けたかを、まだ親に確かめていない分
}

static NEXT: Static<u64> = Static(UnsafeCell::new(0));

impl Output {
    pub fn create(name: &str) -> Option<Output> {
        let (id, path) = if own() {
            (None, download::create(name)?)
        } else {
            *NEXT.get() += 1;
            let id = *NEXT.get();
            let path = String::from_utf8(ask(order(CREATE).number(id).text(name))).ok().filter(|path| !path.is_empty())?;
            (Some(id), path)
        };
        Some(Output { id, path, failed: false, done: false, unchecked: 0 })
    }

    // 書き足す。親に頼むときは、書けなかったことは CHECK_EVERY ごとと finish で分かる
    pub fn append(&mut self, data: &[u8]) -> Option<()> {
        match self.id {
            Some(id) => {
                tell(order(APPEND).number(id).bytes(data));
                self.unchecked += data.len();
                if self.unchecked >= CHECK_EVERY {
                    self.unchecked = 0;
                    self.failed = ask(order(CHECK).number(id)).is_empty();
                }
            }
            None => self.failed |= kingy::append_file(&self.path, data).is_none(),
        }
        (!self.failed).then_some(())
    }

    pub fn finish(mut self) -> Option<String> {
        let ok = match self.id {
            Some(id) => !ask(order(FINISH).number(id)).is_empty(),
            None => !self.failed,
        };
        self.done = ok;
        ok.then(|| self.path.clone())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        match self.id {
            _ if self.done => {}
            Some(id) => tell(order(DISCARD).number(id)),
            None => {
                kingy::delete(&self.path);
            }
        }
    }
}

// 音楽のファイルを Player で開く
pub fn play(path: &str) -> Option<()> {
    if own() {
        return kingy::launch(PLAYER, path).ok();
    }
    (!ask(order(PLAY).text(path)).is_empty()).then_some(())
}

// 親の側。開いてよい手元のファイル（利用者が開いたものと、そこからたどったもの）
#[derive(Default)]
pub struct Opened(VecDeque<String>);

// url の # より前
fn document(url: &Url) -> String {
    String::from(url.as_str().split('#').next().unwrap_or(""))
}

impl Opened {
    pub fn add(&mut self, url: &Url) {
        self.add_all(&[url]);
    }

    // urls は、数が多くても全部覚える（戻るときに要る）
    fn add_all(&mut self, urls: &[&Url]) {
        let new: BTreeSet<String> = urls.iter().filter(|url| is_local(url)).map(|url| document(url)).collect();
        if new.is_empty() {
            return;
        }
        let max = OPENED.max(new.len());
        self.0.retain(|old| !new.contains(old));
        self.0.extend(new);
        self.0.drain(..self.0.len().saturating_sub(max));
    }

    // 子が出していると言う url を受け取ってよいか。local は、手元のファイルを見せている子か
    pub fn shows(&mut self, local: bool, url: &Url) -> bool {
        if local {
            self.add(url);
        }
        local || !is_local(url) || self.0.contains(&document(url))
    }

    // 子が、to への移動と履歴を引き継いでよいか。引き継ぐのは、種類の違う子へだけ
    pub fn hands_over(&mut self, local: Option<bool>, to: &Url, history: &[&Url]) -> bool {
        if local != Some(!is_local(to)) {
            return false;
        }
        if local == Some(true) {
            self.add_all(history);
        }
        let known: BTreeSet<&String> = self.0.iter().collect();
        history.iter().chain([&to]).all(|url| !is_local(url) || known.contains(&document(url)))
    }
}

fn address(order: &mut Reader) -> Option<Url> {
    Url::parse(&order.text()?, None).ok()
}

// 親の側。子のタスク 1 つの頼みを受ける
pub struct Desk {
    outputs: Vec<(u64, Output)>,
    saved: VecDeque<String>, // 書き終えたファイル
    forgetting: VecDeque<Url>, // 子が前の文書を止めたら、データを消すサイト
    sessions: Rc<RefCell<Sessions>>, // ウィンドウで 1 つ
}

// 子が消すように頼まずに終わっても、消す
impl Drop for Desk {
    fn drop(&mut self) {
        self.forgetting.iter().for_each(|url| forget(url, &self.sessions));
    }
}

impl Desk {
    pub fn new(sessions: Rc<RefCell<Sessions>>) -> Desk {
        Desk { outputs: Vec::new(), saved: VecDeque::new(), forgetting: VecDeque::new(), sessions }
    }

    pub fn forget(&mut self, url: Url) {
        self.forgetting.push_back(url);
    }

    // local は、子に手元のファイルを見せているか。返事があれば返す
    pub fn serve(&mut self, order: &[u8], local: bool) -> Option<Vec<u8>> {
        let mut order = Reader(order);
        let kind = order.number()?;
        // 手元のファイルから見ると、どのサイトも別のサイト
        let scope = |bits: u64| if local { Scope::CROSS } else { Scope::from_bits(bits) };
        match kind {
            LOAD => return Some(order.text().zip(order.number()).map_or(Vec::new(), |(origin, frame)| load_storage(&origin, frame != 0))),
            SAVE => {
                let saved = save_storage(&order.text()?, order.bytes()?, order.number()? != 0);
                return (order.number()? != 0).then(|| if saved { vec![1] } else { Vec::new() });
            }
            LOG => save_console(&order.text()?),
            SPACE => {
                let mut out = Fields::default();
                if let Some(free) = free_space() {
                    out.number(free);
                }
                return Some(out.0);
            }
            CREATE => return Some(self.create(&mut order).unwrap_or_default().into_bytes()),
            APPEND => {
                let (id, data) = (order.number()?, order.bytes()?);
                self.output(id)?.append(data);
            }
            CHECK => {
                let ok = order.number().and_then(|id| self.output(id)).is_some_and(|output| !output.failed);
                return Some(if ok { vec![1] } else { Vec::new() });
            }
            FINISH => return Some(self.finish(&mut order).map_or(Vec::new(), |()| vec![1])),
            DISCARD => {
                let id = order.number()?;
                self.outputs.retain(|(other, _)| *other != id);
            }
            PLAY => {
                let path = order.text().filter(|path| local || self.saved.contains(path));
                return Some(path.and_then(|path| play(&path)).map_or(Vec::new(), |()| vec![1]));
            }
            SITE => {
                let site = site(&order.text()?);
                let autoplay = match site.autoplay {
                    Autoplay::Blocked => 0,
                    Autoplay::AfterActivation => 1,
                    Autoplay::Allowed => 2,
                };
                let storage = match site.storage {
                    Storage::Blocked => 0,
                    Storage::FirstParty => 1,
                    Storage::Allowed => 2,
                };
                return Some(vec![site.clipboard.into(), site.popups.into(), autoplay, storage, site.scripts.into()]);
            }
            FORGET => forget(&self.forgetting.pop_front()?, &self.sessions),
            COOKIE => {
                let cookies = address(&mut order).and_then(|url| Some(cookie::get(&url, order.number()? != 0, scope(order.number()?))));
                return Some(cookies.unwrap_or_default().into_bytes());
            }
            SET_COOKIE => cookie::set(&address(&mut order)?, &order.text()?, order.number()? != 0, scope(order.number()?)),
            SECURE => return Some(if order.text().is_some_and(|host| hsts::known(&host)) { vec![1] } else { Vec::new() }),
            SET_SECURE => hsts::keep(&address(&mut order)?, &order.text()?),
            // 手元のファイルは sessionStorage を持たない。前のサイトへ戻ることがあるので、離れたことにもしない
            SESSION_VISIT | SESSION_EMBED | SESSION_SAVE if local => {}
            SESSION_LOAD if local => return Some(Vec::new()),
            SESSION_VISIT => self.sessions.borrow_mut().visit(&order.text()?),
            SESSION_EMBED => self.sessions.borrow_mut().embed(&order.text()?, &order.text()?, &order.text()?),
            SESSION_LOAD => {
                let items = order.text().zip(order.text()).map(|(top, origin)| self.sessions.borrow().load(&top, &origin)).unwrap_or_default();
                return Some(core::mem::take(&mut write_items(&mut Fields::default(), &items).0));
            }
            SESSION_SAVE => {
                let (top, origin) = (order.text()?, order.text()?);
                self.sessions.borrow_mut().save(&top, &origin, &read_items(&mut order).unwrap_or_default());
            }
            _ => {}
        }
        None
    }

    fn output(&mut self, id: u64) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|(other, _)| *other == id).map(|(_, output)| output)
    }

    fn create(&mut self, order: &mut Reader) -> Option<String> {
        let (id, name) = (order.number()?, order.text()?);
        if self.outputs.len() >= OUTPUTS || self.output(id).is_some() {
            return None;
        }
        let output = Output::create(&download::safe_name(&name))?;
        let path = output.path.clone();
        self.outputs.push((id, output));
        Some(path)
    }

    fn finish(&mut self, order: &mut Reader) -> Option<()> {
        let id = order.number()?;
        let at = self.outputs.iter().position(|(other, _)| *other == id)?;
        let path = self.outputs.swap_remove(at).1.finish()?;
        self.saved.push_back(path);
        if self.saved.len() > OUTPUTS {
            self.saved.pop_front();
        }
        Some(())
    }
}
