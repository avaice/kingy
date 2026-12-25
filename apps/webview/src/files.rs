// ページのためのファイルの読み書き。
// 子のタスクは、最初のページを開く前にファイルの権限を手放し（confine）、決まった用だけを親に頼む。親は Desk で受ける
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use kingy::Permission;

use crate::api::{self, Static, allowed};
use crate::download;
use crate::net::{self, Url};
use crate::page::message;
use crate::sites::{self, Site};
use crate::wire::{self, Fields, Reader};

const STORAGE_DIR: &str = "system/storage";
const CONSOLE: &str = "console.txt";
const OUTPUTS: usize = 4; // 1 つのページが同時に書けるファイルの数
const PLAYER: &str = "player";

// 子のタスクの用
const LOAD: u64 = 0; // 出どころ → 中身
const SAVE: u64 = 1; // 出どころ、中身
const LOG: u64 = 2; // 中身
const SPACE: u64 = 3; // → 空き
const CREATE: u64 = 4; // 番号、名前 → 道すじ
const APPEND: u64 = 5; // 番号、中身
const FINISH: u64 = 6; // 番号 → 書けたか
const DISCARD: u64 = 7; // 番号
const PLAY: u64 = 8; // 道すじ → 開けたか
const SITE: u64 = 9; // サイトの名前 → 変えた権限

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

fn own() -> bool {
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

fn storage_path(origin: &str) -> String {
    // 名前に使えない文字があるので、ハッシュにする
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in origin.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    format!("{STORAGE_DIR}/{h:016x}.txt")
}

fn read(path: &str) -> Vec<u8> {
    let Some(size) = allowed(Permission::Read).then(|| kingy::read_file(path, &mut [])).flatten() else { return Vec::new() };
    let mut data = vec![0u8; size];
    kingy::read_file(path, &mut data).map_or(Vec::new(), |_| data)
}

// localStorage のファイル（なければ空）
pub fn load_storage(origin: &str) -> Vec<u8> {
    if !own() {
        return ask(order(LOAD).text(origin));
    }
    read(&storage_path(origin))
}

pub fn save_storage(origin: &str, data: &[u8]) {
    if !own() {
        return tell(order(SAVE).text(origin).bytes(data));
    }
    if !allowed(Permission::Write) {
        return;
    }
    let path = storage_path(origin);
    if kingy::write_file(&path, data).is_none() {
        kingy::create_dir("system");
        kingy::create_dir(STORAGE_DIR);
        kingy::write_file(&path, data);
    }
}

// name のサイトの設定。親に聞けなければ、すべて断る
pub fn site(name: &str) -> Site {
    if own() {
        return sites::parse(&String::from_utf8_lossy(&read(sites::PATH)), name);
    }
    let answer = ask(order(SITE).text(name));
    let allowed = |at: usize| answer.get(at) == Some(&1);
    Site { clipboard: allowed(0), popups: allowed(1) }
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
        Some(Output { id, path, failed: false, done: false })
    }

    // 書き足す。親に頼むときは、書けなかったことは finish で分かる
    pub fn append(&mut self, data: &[u8]) -> Option<()> {
        match self.id {
            Some(id) => tell(order(APPEND).number(id).bytes(data)),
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

// 親の側。子のタスク 1 つの頼みを受ける
#[derive(Default)]
pub struct Desk {
    outputs: Vec<(u64, Output)>,
    saved: VecDeque<String>, // 書き終えたファイル
}

impl Desk {
    // local は、子に手元のファイルを見せているか。返事があれば返す
    pub fn serve(&mut self, order: &[u8], local: bool) -> Option<Vec<u8>> {
        let mut order = Reader(order);
        let kind = order.number()?;
        match kind {
            LOAD => return Some(order.text().map_or(Vec::new(), |origin| load_storage(&origin))),
            SAVE => save_storage(&order.text()?, order.bytes()?),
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
                return Some(vec![site.clipboard.into(), site.popups.into()]);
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
