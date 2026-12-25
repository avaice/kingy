// 子のタスク。窓を持たず、親（アプリ）の窓の一部に絵を出す（ブラウザの <k-webview> のページ）
//   親が決めた場所（area）のうち、親が手前に出しているもの（covers）を除いた所（穴）に、子の絵を写す。
//   穴の中で押したマウスは子へ、キーはフォーカスのある方へ渡す。親と子は SEND・RECV で知らせを送り合う
use crate::graphics::{self, Rect};
use crate::table::Table;
use crate::{keyboard, memory, process};

pub const COVERS: usize = 8; // 手前に出すものの数
const QUEUE_PAGES: usize = 8; // 片方向の知らせをためる大きさ（32KB）
const EVENTS: usize = 64;
pub const NOBODY: usize = usize::MAX; // ポインターがどこにもない

#[derive(Clone, Copy)]
struct Queue {
    addr: usize, // 物理ページ（0 = なし）
    read: usize,
    len: usize,
}

impl Queue {
    const EMPTY: Queue = Queue { addr: 0, read: 0, len: 0 };
    const SIZE: usize = QUEUE_PAGES * memory::PAGE_SIZE;

    fn at(&self, i: usize) -> *mut u8 {
        (self.addr + (self.read + i) % Self::SIZE) as *mut u8
    }

    // 長さ（4byte）と中身を入れる。入らなければ false
    fn push(&mut self, data: &[u8]) -> bool {
        if self.addr == 0 || self.len + 4 + data.len() > Self::SIZE {
            return false;
        }
        let head = self.len;
        for (i, &b) in (data.len() as u32).to_le_bytes().iter().chain(data).enumerate() {
            unsafe { *self.at(head + i) = b };
        }
        self.len += 4 + data.len();
        true
    }

    // 1 つ取り出して buf に入るだけ写す。全体の長さを返す
    fn pop(&mut self, buf: &mut [u8]) -> Option<usize> {
        if self.len < 4 {
            return None;
        }
        let mut size = [0u8; 4];
        for (i, b) in size.iter_mut().enumerate() {
            *b = unsafe { *self.at(i) };
        }
        let size = u32::from_le_bytes(size) as usize;
        for (i, b) in buf.iter_mut().take(size).enumerate() {
            *b = unsafe { *self.at(4 + i) };
        }
        self.read = (self.read + 4 + size) % Self::SIZE;
        self.len -= 4 + size;
        Some(size)
    }

    fn open(&mut self) -> bool {
        *self = Queue::EMPTY;
        self.addr = memory::alloc_contiguous(QUEUE_PAGES).unwrap_or(0);
        self.addr != 0
    }

    fn close(&mut self) {
        if self.addr != 0 {
            for page in 0..QUEUE_PAGES {
                memory::free(self.addr + page * memory::PAGE_SIZE);
            }
        }
        *self = Queue::EMPTY;
    }
}

#[derive(Clone, Copy)]
struct Child {
    used: bool,
    parent: usize, // 0 = 親が終わった
    alive: bool,   // タスクが動いている。終わっても、親が RECV で知るまでは残す
    area: Option<Rect>, // 親のアプリの画面の中（画素）
    covers: [Rect; COVERS],
    cover_count: usize,
    to_child: Queue,
    to_parent: Queue,
    events: [u64; EVENTS],
    event_read: usize,
    event_write: usize,
}

impl Child {
    const EMPTY: Child = Child {
        used: false,
        parent: 0,
        alive: false,
        area: None,
        covers: [Rect::new(0, 0, 0, 0); COVERS],
        cover_count: 0,
        to_child: Queue::EMPTY,
        to_parent: Queue::EMPTY,
        events: [0; EVENTS],
        event_read: 0,
        event_write: 0,
    };

    fn covers(&self) -> &[Rect] {
        &self.covers[..self.cover_count]
    }

    // 子の絵を出す所に入っているか（親のアプリの画面の画素）
    fn holds(&self, x: usize, y: usize) -> bool {
        self.area.is_some_and(|area| area.contains(x, y)) && !self.covers().iter().any(|c| c.contains(x, y))
    }
}

// 親（アプリ）ごとの入力の向き先。0 = 親、ほかは子のタスク
#[derive(Clone, Copy)]
struct Input {
    focus: usize, // キー
    grab: usize,  // 押したまま動かしているマウス
    hover: usize, // ポインターの下
}

// 子の表と、親ごとの入力の向き先。タスクの番号で引き、タスクが増えたら伸ばす（process::slot）
static mut CHILDREN: Table<Child> = Table::new(&Child::EMPTY);
const NO_INPUT: Input = Input { focus: 0, grab: 0, hover: NOBODY };
static mut INPUTS: Table<Input> = Table::new(&NO_INPUT);

fn children() -> &'static mut Table<Child> {
    unsafe { &mut *(&raw mut CHILDREN) }
}

fn inputs() -> &'static mut Table<Input> {
    unsafe { &mut *(&raw mut INPUTS) }
}

fn input(parent: usize) -> &'static mut Input {
    &mut inputs()[parent]
}

// task 番目まで使えるようにする。メモリが足りなければ false
pub fn reach(task: usize) -> bool {
    children().reach(task) && inputs().reach(task)
}

// ここから下は、割り込みを止めた状態で呼ぶ

// 空いている子の場所（タスクが終わっていても、親が知るまでは使わない）
pub fn free(task: usize) -> bool {
    !children()[task].used
}

pub fn open(task: usize, parent: usize) -> bool {
    let child = &mut children()[task];
    *child = Child::EMPTY;
    if !child.to_child.open() || !child.to_parent.open() {
        child.to_child.close();
        child.to_parent.close();
        return false;
    }
    (child.used, child.parent, child.alive) = (true, parent, true);
    true
}

fn release(task: usize) {
    let child = &mut children()[task];
    child.to_child.close();
    child.to_parent.close();
    *child = Child::EMPTY;
}

pub fn parent(task: usize) -> Option<usize> {
    let child = &children()[task];
    (child.used && child.alive && child.parent != 0).then_some(child.parent)
}

// 子のタスクが終わった。親がいれば、RECV で知るまで残す
pub fn exited(task: usize) {
    let Some(parent) = parent(task) else {
        release(task);
        return;
    };
    let child = &mut children()[task];
    child.alive = false;
    let had = child.area.take();
    let input = input(parent);
    if input.focus == task {
        input.focus = 0;
        keyboard::resync();
    }
    if input.grab == task {
        input.grab = 0;
    }
    if input.hover == task {
        input.hover = NOBODY;
    }
    if let Some(area) = had {
        repaint_parent(parent, area);
    }
}

// 親のタスクが終わる。子を終わらせて、終わっている子は片付ける
pub fn parent_exiting(parent: usize) -> impl Iterator<Item = usize> {
    *input(parent) = NO_INPUT;
    (0..children().len()).filter(move |&task| {
        let child = &mut children()[task];
        if !child.used || child.parent != parent {
            return false;
        }
        if !child.alive {
            release(task);
            return false;
        }
        child.parent = 0;
        child.area = None;
        true
    })
}

// 親が子の場所を決める。rects[0] が場所、後ろは手前に出すもの。空なら出さない
pub fn place(parent: usize, task: usize, rects: &[Rect]) -> bool {
    if self::parent(task) != Some(parent) {
        return false;
    }
    let child = &mut children()[task];
    let before = child.area;
    child.area = rects.first().copied().filter(|r| r.w > 0 && r.h > 0);
    child.cover_count = rects.len().saturating_sub(1).min(COVERS);
    for (slot, rect) in child.covers.iter_mut().zip(rects.iter().skip(1)) {
        *slot = *rect;
    }
    if let Some(before) = before {
        repaint_parent(parent, before);
    }
    if let Some(area) = children()[task].area {
        repaint_child(task, area);
    }
    true
}

// 送る。親から子へ（to は子のタスク）、子から親へ（to は 0）
pub fn send(from: usize, to: usize, data: &[u8]) -> bool {
    if to == 0 {
        let Some(parent) = parent(from) else { return false };
        process::wake(parent);
        return children()[from].to_parent.push(data);
    }
    if self::parent(to) != Some(from) {
        return false;
    }
    process::wake(to);
    children()[to].to_child.push(data)
}

pub enum Received {
    Message(usize),
    Empty,
    Gone, // 子が終わった（このあと子の番号は使えない）
}

// 受け取る。親は子のタスクから、子は 0（親）から
pub fn receive(task: usize, from: usize, buf: &mut [u8]) -> Option<Received> {
    if from == 0 {
        parent(task)?;
        return Some(children()[task].to_child.pop(buf).map_or(Received::Empty, Received::Message));
    }
    let child = &mut children()[from];
    if !child.used || child.parent != task {
        return None;
    }
    if let Some(size) = child.to_parent.pop(buf) {
        return Some(Received::Message(size));
    }
    if child.alive {
        return Some(Received::Empty);
    }
    release(from);
    Some(Received::Gone)
}

// キーを渡す先を変える（0 = 親）
pub fn focus(parent: usize, task: usize) -> bool {
    if task != 0 && self::parent(task) != Some(parent) {
        return false;
    }
    let input = input(parent);
    if input.focus != task {
        input.focus = task;
        keyboard::resync(); // 押している Shift などを、新しい受け手に伝える
    }
    true
}

// 前にいるアプリのキーを読むタスク
pub fn key_reader(foreground: usize) -> usize {
    if !process::is_app(foreground) {
        return foreground;
    }
    match input(foreground).focus {
        0 => foreground,
        task if parent(task) == Some(foreground) => task,
        _ => foreground,
    }
}

// アプリの画面の (x, y)（画素）に届いたマウスの知らせを、渡す先に向ける。子なら、子の中の画素の位置も返す
//   down: ボタンを押した。released: すべてのボタンを離した
pub fn route(parent: usize, x: isize, y: isize, down: bool, released: bool) -> Option<(usize, isize, isize)> {
    let input = input(parent);
    let target = if input.grab != 0 {
        input.grab
    } else {
        (x >= 0 && y >= 0)
            .then(|| (0..children().len()).find(|&t| self::parent(t) == Some(parent) && children()[t].holds(x as usize, y as usize)))
            .flatten()
            .unwrap_or(0)
    };
    if down {
        input.grab = target;
        if input.focus != target {
            input.focus = target;
            keyboard::resync();
        }
    }
    if released {
        input.grab = 0;
    }
    let area = children()[target].area.filter(|_| target != 0)?;
    Some((target, x - area.x as isize, y - area.y as isize))
}

// ポインターの下が変わった（前の所に出たことを伝えるため、前の向き先を返す）
pub fn hover(parent: usize, target: usize) -> Option<usize> {
    let input = input(parent);
    let before = core::mem::replace(&mut input.hover, target);
    (before != target).then_some(before)
}

pub fn hovered(parent: usize) -> usize {
    input(parent).hover
}

pub fn push_event(task: usize, event: u64) {
    process::wake(task);
    let child = &mut children()[task];
    let last = (child.event_write + EVENTS - 1) % EVENTS;
    if event >> 48 == 1 && child.event_read != child.event_write && child.events[last] >> 48 == 1 {
        child.events[last] = event; // 続けて動いたら、最後の位置だけ残す
        return;
    }
    if child.event_read != child.event_write && let Some(event) = crate::desktop::merge_scroll(child.events[last], event) {
        child.events[last] = event;
        return;
    }
    let next = (child.event_write + 1) % EVENTS;
    if next == child.event_read {
        child.event_read = (next + 1) % EVENTS;
    }
    child.events[child.event_write] = event;
    child.event_write = next;
}

pub fn pop_event(task: usize) -> Option<u64> {
    let child = &mut children()[task];
    if child.event_read == child.event_write {
        return None;
    }
    let event = child.events[child.event_read];
    child.event_read = (child.event_read + 1) % EVENTS;
    Some(event)
}

// 画素の写し方。どちらもアプリの画面のバッファで、アプリの画面は top 行目から始まる
fn top() -> usize {
    graphics::px(crate::graphics::TOP_ROWS)
}

// area から holes を除いた所ごとに draw を呼ぶ
fn outside(area: Rect, holes: &[Rect], draw: &mut impl FnMut(Rect)) {
    if area.w == 0 || area.h == 0 {
        return;
    }
    let Some((hole, rest)) = holes.split_first() else {
        return draw(area);
    };
    let Some(overlap) = area.intersect(*hole) else {
        return outside(area, rest, draw);
    };
    for piece in [
        Rect::new(area.x, area.y, area.w, overlap.y - area.y),
        Rect::new(area.x, overlap.bottom(), area.w, area.bottom() - overlap.bottom()),
        Rect::new(area.x, overlap.y, overlap.x - area.x, overlap.h),
        Rect::new(overlap.right(), overlap.y, area.right() - overlap.right(), overlap.h),
    ] {
        outside(piece, rest, draw);
    }
}

// 親のアプリの画面の area（画素）を、親の絵で写す（子の穴は除く）
fn copy_parent(parent: usize, buffer: usize, area: Rect) {
    let Some(screen) = process::screen(parent) else { return };
    let top = top();
    let mut holes = [Rect::new(0, 0, 0, 0); process::CHILDREN];
    let mut count = 0;
    for task in 0..children().len() {
        let child = &children()[task];
        if let (Some(owner), Some(area)) = (self::parent(task), child.area) && owner == parent {
            holes[count] = area;
            count += 1;
        }
    }
    outside(area, &holes[..count], &mut |piece| graphics::copy_rect(buffer, Some(screen), piece.x, piece.y + top, piece.w, piece.h));
    // 子の場所のうち、親が手前に出しているもの
    for task in 0..children().len() {
        let child = &children()[task];
        if let (Some(owner), Some(spot)) = (self::parent(task), child.area) && owner == parent {
            for cover in child.covers() {
                if let Some(piece) = area.intersect(spot).and_then(|a| a.intersect(*cover)) {
                    graphics::copy_rect(buffer, Some(screen), piece.x, piece.y + top, piece.w, piece.h);
                }
            }
        }
    }
}

// 子の絵の (x, y) から w × h（子の中の画素）を、親の画面に写す
fn copy_child(task: usize, buffer: usize, area: Rect) {
    let child = &children()[task];
    let (Some(parent), Some(spot)) = (parent(task), child.area) else { return };
    let shifted = Rect::new(spot.x + area.x, spot.y + area.y, area.w, area.h);
    let Some(target) = shifted.intersect(spot) else { return };
    let (Some(screen), top) = (process::screen(parent), top()) else { return };
    outside(target, child.covers(), &mut |piece| {
        graphics::copy_shifted(buffer, piece.x - spot.x, piece.y - spot.y + top, screen, piece.x, piece.y + top, piece.w, piece.h);
    });
    crate::desktop::invalidate(parent, Rect::new(target.x, target.y + top, target.w, target.h));
}

// 子が描いた area（子の中の画素）を出す
pub fn present_child(task: usize, buffer: usize, area: Rect) {
    copy_child(task, buffer, area);
}

// 親が描いた area（アプリの画面の画素）を出す
pub fn present_parent(parent: usize, buffer: usize, area: Rect) {
    copy_parent(parent, buffer, area);
}

// 場所が変わったので、親の area を親の絵で描き直す
fn repaint_parent(parent: usize, area: Rect) {
    let Some(buffer) = process::direct_buffer(parent) else { return };
    copy_parent(parent, buffer, area);
    crate::desktop::invalidate(parent, Rect::new(area.x, area.y + top(), area.w, area.h));
}

fn repaint_child(task: usize, area: Rect) {
    let Some(buffer) = process::direct_buffer(task) else { return };
    copy_child(task, buffer, Rect::new(0, 0, area.w, area.h));
}
