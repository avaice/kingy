// アプリの文書を画面いっぱいに出して動かす。文書の中の <k-webview> には、Web のページを出して動かす。
// ページは子のタスク（page::run）で動かす。画面に出さないときと apprun では、同じプロセスで動かす
use crate::api::{self, Find, Static, WebviewOp};
use crate::frame::{Frame, Viewport, inside, union};
use crate::files::{self, Desk, Opened};
use crate::guard::{self, Visiting};
use crate::live::HEAP_LIMIT;
use crate::modal;
use crate::net::{self, Url};
use crate::session::Sessions;
use crate::page::{self, Asked, Handover, LAUNCH_MAX, Page, Question, State, message};
use crate::pulse::Turn;
use crate::swipe::Swipe;
use crate::wire::{self, Fields, Joiner, Reader};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{RefCell, UnsafeCell};
use engine::{NodeId, NodeKind, names};
use kingy::keyboard::Key;
use kingy::{PointerKind, Received, Surface};
use ui::Point;

const POPUP_APP: &str = "webtraveler"; // ページに頼まれたものを開くアプリ
const MEMORY_MIN: u64 = 64 << 20; // 新しいウィンドウを開くのに要る空き（byte）
const OPENING_MS: f64 = 2000.0; // 文書の読み込みが終わらなくても、最初の画面を出すまでの時間
const WINDOWS: usize = 5; // ページが開けるのは、このウィンドウの数まで（1 つに子のタスクを 3 つまで使い、カーネルが動かせる子は 16 まで。ダウンロードの分は数えない）
const LEAVING_MAX: usize = 1; // 文書を片付けている子の数
const PARKED_MAX: usize = 4; // ダウンロードを続けている子も合わせた数

// 子のタスク 1 つ
struct Task {
    id: u64,
    outbox: VecDeque<Vec<u8>>, // まだ送れていない知らせ
    amend: Option<Vec<u8>>, // outbox の後に送る AMEND。送る前に次が来たら、置き換える
    leaving: Option<u64>, // LEAVE を送った時刻（LEFT が届くまで）
    joiner: Joiner,
    desk: Desk,
    heard: u64,   // 最後に知らせが届いた時刻
    download: State, // 出していないときに届いた、ダウンロードの状態
}

enum Told {
    Message(u8, Vec<u8>),
    Gone, // 子が終わった
    Busy, // まだ届いているかもしれないが、時間を使い切った
}

const BUDGET: u64 = 100; // 1 回に子 1 つの知らせを受け取り続ける時間（1 秒をこれで割る）
const PATIENCE: u64 = 5; // 子のタスクの返事を待つ時間（秒）
const WATCH_MS: f64 = 100.0; // 待っている間に確かめる間隔
const CLOSING: u64 = 3; // 閉じるときに、子が書き終えるのを待つ時間（秒）。1 秒の間何も届かなければ、待たずに閉じる

// 引き継いだ移動。文書ができたら、出す子を入れ替える
struct Coming {
    task: Task,
    from: u64,  // HAND_OVER の番号
    first: Visiting, // 初めに引き継いだ移動。転送された続きが、頼んだ文書を偽れないように
    asker: Option<String>, // それを頼んだ子のサイト（files::owner）
    held: Option<Handover>, // まだ渡していない。同じサイトの前の子が、保存データを書き終えるのを待っている
    arrived: bool, // 文書ができた。前の子が操作を終えたら出す
    asked: Option<(Asked, Question)>, // 利用者に聞いていること
}

// task に頼んだ操作。終わるまでは、引き継いだ子を出さない（操作が、その移動をやめるかもしれない）
struct Pending {
    number: u64, // SYNC の番号
    since: u64,
    to: Option<(u8, Vec<u8>)>, // 行き先のある移動。task が答えなければ、代わりに出した子に頼む
}

// 子のタスクで動いているページ
struct Remote {
    task: Option<Task>,    // None = 落ちた
    coming: Option<Coming>, // 別のサイトのページは、別の子で開く。task から引き継いだ移動を読み込んでいる子
    parked: Vec<Task>,     // 出さなくなった子。文書を片付けて、ダウンロードが終わるまで残す
    turns: u64,            // 最後に使った SYNC の番号
    pending: Option<Pending>,
    sessions: Rc<RefCell<Sessions>>,
    opened: Opened,
    busy: bool,            // 子からの知らせが、まだ残っているかもしれない
    lost: bool,            // 子がなくなったことを、まだアプリに伝えていない
    placed: Vec<[u32; 4]>, // 最後に伝えた場所と、手前に出すもの
    size: (i32, i32, u32), // 最後に伝えた大きさと倍率
    state: State,          // 子から届いた状態
    history: String,
}

enum Kind {
    Local(Page),
    Remote(Remote),
}

// <k-webview> 1 つ
struct Embed {
    node: NodeId,
    src: Option<String>, // 最後に見た src 属性
    rect: [i32; 4],      // アプリの画面の中（画素）
    covers: Vec<[i32; 4]>, // アプリの文書のうち、このページより手前に出るもの（画素）
    told: State,         // 属性に書いた状態
    refused: u64,        // 最後にやめたパスキーの要求（State::passkey_id）
    quiet: Option<u64>,  // パスキーをやめた時刻。続けて何度も頼めないよう、利用者がその後で操作するまで、どのサイトの要求も断る
    kind: Kind,
}

pub struct View {
    surface: Surface,
    size: (u64, u64), // surface を借りたときの画面の大きさ（論理）
    outer: Option<(u64, u64)>,
    opening: Option<f64>, // 開き始めた時刻（最初の画面を出すまで）
    app: Frame,
    pages: Vec<Embed>,
    asked: Option<Visiting>,     // ほかのウィンドウのページに頼まれて起動したときの、最初の行き先
    focus: Option<usize>,        // キーを渡すページ（None ならアプリ）
    app_focus: Option<NodeId>,   // 最後に見た、アプリの文書のフォーカス
    hover: Option<usize>,        // ポインタの下のページ（同じプロセスのもの）
    swipe: Swipe,
    held: Option<Option<usize>>, // ボタンを押した所（離すまでそこへ渡す）
    buf: Vec<u8>,                // 子からの知らせを受け取る所
    focused: bool,               // 最後に見た、ウィンドウが前面かどうか
    overlays: (Vec<[u32; 4]>, u8), // 最後にカーネルに渡した、最前面の矩形と透かすもの
    asking: bool,                  // アプリのダイアログを出している
    headless: Option<Headless>,    // 画面に出さずに動かしている（kingy.preview）
}

// 画面に出さずに動かすときの、描く場所と入力。surface は pixels を指す
pub struct Headless {
    pixels: Vec<u32>,
    keys: VecDeque<u8>,     // スキャンコード
    pointers: VecDeque<u64>, // ポインタのイベント（POLL_POINTER と同じ形）
}

impl Task {
    fn spawn(sessions: &Rc<RefCell<Sessions>>) -> Option<Task> {
        let id = kingy::spawn_child("")?;
        Some(Task { id, outbox: VecDeque::new(), amend: None, leaving: None, joiner: Joiner::default(), desk: Desk::new(sessions.clone()), heard: 0, download: State::default() })
    }

    // 送る。子の受け取りが追いつかない分は、ためておく
    fn send(&mut self, kind: u8, body: &[u8]) {
        self.outbox.extend(wire::parts(kind, body));
        self.flush();
    }

    fn flush(&mut self) {
        while self.outbox.front().is_some_and(|data| kingy::send(self.id, data)) {
            self.outbox.pop_front();
        }
        if self.outbox.is_empty()
            && let Some(body) = self.amend.take()
        {
            self.send(message::AMEND, &body);
        }
    }

    // 終わらせる
    fn end(self) {
        kingy::kill(self.id as u16);
        modal::remove_child(self.id);
        ENDED.get().push(self.id);
    }

    // until までに、子からの知らせを 1 つ受け取る。ファイルの頼みは、ここで済ませる
    fn receive(&mut self, buf: &mut [u8], until: u64) -> Option<Told> {
        self.flush();
        loop {
            if kingy::ticks() >= until {
                return Some(Told::Busy);
            }
            let n = match kingy::receive(self.id, buf)? {
                Received::Gone => return Some(Told::Gone),
                Received::Message(n) => n.min(buf.len()),
            };
            self.heard = kingy::ticks();
            match self.joiner.push(&buf[..n]) {
                Some((message::FILE, order)) => {
                    if let Some(answer) = self.desk.serve(&order) {
                        self.send(message::FILE, &answer);
                    }
                }
                Some((kind, body)) => return Some(Told::Message(kind, body)),
                None => {}
            }
        }
    }
}

// 終わらせた子。終わったことを受け取るまで、カーネルに番号とメモリが残る
static ENDED: Static<Vec<u64>> = Static(UnsafeCell::new(Vec::new()));

fn reap(buf: &mut [u8]) {
    ENDED.get().retain(|&id| {
        loop {
            match kingy::receive(id, buf) {
                Some(Received::Message(_)) => {}
                Some(Received::Gone) => return false,
                None => return true,
            }
        }
    });
}

fn late(since: u64) -> bool {
    kingy::ticks() >= since + PATIENCE * kingy::ticks_per_second()
}

impl Remote {
    fn new() -> Remote {
        let sessions = Rc::default();
        Remote { task: Task::spawn(&sessions), sessions, coming: None, parked: Vec::new(), turns: 0, pending: None, opened: Opened::default(), busy: false, lost: false, placed: Vec::new(), size: (0, 0, 0), state: State::default(), history: String::from("[]") }
    }

    // 出していない子のダウンロードも見せる
    fn state(&self) -> State {
        let state = self.state.clone();
        if !state.download.is_empty() {
            return state;
        }
        let Some(parked) = self.parked.iter().find(|task| !task.download.download.is_empty()) else { return state };
        let State { download, downloaded, download_size, download_rate, .. } = parked.download.clone();
        State { download, downloaded, download_size, download_rate, ..state }
    }

    fn sending(&self) -> bool {
        self.task.iter().chain(self.coming.iter().map(|coming| &coming.task)).chain(&self.parked).any(|task| !task.outbox.is_empty())
    }

    fn child(&self) -> Option<u64> {
        self.task.as_ref().map(|task| task.id)
    }

    fn send(&mut self, kind: u8, body: &[u8]) {
        if let Some(task) = &mut self.task {
            task.send(kind, body);
        }
    }

    // 移動の操作を送る
    fn command(&mut self, kind: u8, body: &[u8]) {
        if self.task.is_none() {
            return;
        }
        self.send(kind, body);
        self.turns += 1;
        self.send(message::SYNC, &wire::numbered(self.turns, &[]));
        let to = matches!(kind, message::NAVIGATE | message::VISIT | message::REOPEN).then(|| (kind, body.to_vec()));
        self.pending = Some(Pending { number: self.turns, since: kingy::ticks(), to });
    }

    fn lose(&mut self) {
        self.pending = None;
        if let Some(task) = self.task.take() {
            modal::remove_child(task.id);
        }
        self.reset();
        self.state.loading = false;
        self.state.download.clear();
        self.state.passkey.clear();
        self.lost = true;
    }

    // 子が変わった。場所と大きさを伝え直す
    fn reset(&mut self) {
        self.placed.clear();
        self.size = (0, 0, 0);
    }

    // 子に url を開かせる。落ちていたら起こし直す
    fn open(&mut self, url: &Url, kind: u8, body: &[u8]) {
        if self.task.is_none() {
            self.task = Task::spawn(&self.sessions);
            self.reset();
        }
        self.opened.add(url);
        if self.task.is_some() {
            self.command(kind, body);
        } else {
            self.state.url = String::from(url.as_str());
            self.lose();
        }
    }

    // 子が決まりを守っていない。終わらせる
    fn expel(&mut self) {
        if let Some(task) = self.task.take() {
            task.end();
        }
        self.lose();
    }

    fn show_state(&mut self, state: State) {
        let local = self.task.as_ref().is_some_and(|task| task.desk.local());
        if net::parse(&state.url).is_some_and(|url| !self.opened.shows(local, &url)) {
            return self.expel();
        }
        self.state = state;
    }

    // 今の子では開けない移動を、別の子に引き継ぐ。子が勝手に手元のファイルを開くことはできない
    fn hand_over(&mut self, body: &[u8], app: &mut Frame) {
        let mut body = Reader(body);
        let (Some(from), Reader(body)) = (body.number(), body) else { return self.expel() };
        let owner = self.owner();
        let Some(mut handover) = self.check(owner.as_deref(), body) else { return self.expel() };
        if !handover.visiting().vet(owner.as_deref(), owner.as_deref(), None) {
            return self.expel();
        }
        self.drop_coming(app);
        let first = handover.visiting().clone();
        self.start_coming(from, first, owner, handover);
    }

    // 出している子のサイト
    fn owner(&self) -> Option<String> {
        self.task.as_ref()?.desk.owner().map(String::from)
    }

    // 引き継いだ子が、さらに別のサイトへ転送された
    fn hand_on(&mut self, body: &[u8], app: &mut Frame) {
        let mut body = Reader(body);
        body.number();
        let Reader(body) = body;
        let Some(Coming { task, from, first, asker, .. }) = &self.coming else { return };
        let (from, first, asker) = (*from, first.clone(), asker.clone());
        let owner = task.desk.owner().map(String::from);
        let mut handover = self.check(owner.as_deref(), body);
        handover.take_if(|handover| !handover.visiting().vet(owner.as_deref(), asker.as_deref(), Some(&first)));
        let Some(handover) = handover else { return self.abandon(app, false, true) };
        self.drop_coming(app);
        if self.task.is_some() && files::owner(handover.to()) == self.owner() {
            // 出している子に続けさせる。同じサイトの子を 2 つ動かすと、保存データを古いもので上書きする
            match handover.encode() {
                Some(body) => self.send(message::COME_BACK, &wire::numbered(from, &body)),
                None => self.tell_abandoned(from, false, true),
            }
            return;
        }
        self.start_coming(from, first, asker, handover);
        self.tell_asking(from, false); // 前の子へ伝えた履歴の変化が、届いていないかもしれない
    }

    fn start_coming(&mut self, from: u64, first: Visiting, asker: Option<String>, handover: Handover) {
        let Some(mut task) = Task::spawn(&self.sessions) else { return self.tell_abandoned(from, false, true) };
        task.desk.arrive(handover.to());
        let (width, height, scale) = self.size;
        task.send(message::SIZE, format!("{width} {height} {scale}").as_bytes());
        self.coming = Some(Coming { task, from, first, asker, held: Some(handover), arrived: false, asked: None });
        self.release();
    }

    // 待たせていた移動を渡す
    fn release(&mut self) {
        let Some(coming) = self.coming.as_mut().filter(|coming| coming.held.is_some()) else { return };
        if self.parked.iter().any(|task| task.leaving.is_some() && task.desk.owner() == coming.task.desk.owner()) {
            return;
        }
        match coming.held.take().and_then(Handover::encode) {
            Some(body) => coming.task.send(message::TAKE_OVER, &body),
            None => {
                let from = coming.from;
                self.coming.take().into_iter().for_each(|coming| coming.task.end());
                self.tell_abandoned(from, false, true);
            }
        }
    }

    // owner の子が引き継いでよい移動か
    fn check(&mut self, owner: Option<&str>, body: &[u8]) -> Option<Handover> {
        Handover::decode(body).filter(|handover| self.opened.hands_over(owner, handover.to(), &handover.history()))
    }

    // 引き継いだ移動の間に、前の文書の履歴が変わった
    fn amend(&mut self, body: &[u8]) {
        let owner = self.owner();
        let Some(mut handover) = self.check(owner.as_deref(), body) else { return self.expel() };
        let Some(coming) = &mut self.coming else { return };
        if let Some(held) = &mut coming.held {
            *handover.visiting() = held.visiting().clone();
            *held = handover;
        } else {
            coming.task.amend = Some(body.into());
            coming.task.flush();
        }
    }

    // 引き継いだ移動をやめる
    fn drop_coming(&mut self, app: &mut Frame) {
        self.drop_question(app);
        if let Some(coming) = self.coming.take() {
            coming.task.end();
        }
    }

    // 引き継いだ移動が、文書を出さずに終わった。ダウンロードを始めていれば続けさせる
    fn abandon(&mut self, app: &mut Frame, declined: bool, broken: bool) {
        self.drop_question(app);
        let Some(Coming { task, from, .. }) = self.coming.take() else { return };
        if broken { task.end() } else { self.park(task) }
        self.tell_abandoned(from, declined, broken);
    }

    // 引き継いだ子が落ちた
    fn lose_coming(&mut self, app: &mut Frame) {
        self.drop_question(app);
        if let Some(Coming { task, from, .. }) = self.coming.take() {
            modal::remove_child(task.id);
            self.tell_abandoned(from, false, true);
        }
    }

    fn tell_abandoned(&mut self, from: u64, declined: bool, broken: bool) {
        self.send(message::ABANDONED, &Fields::default().number(from).number(declined.into()).number(broken.into()).0);
    }

    fn tell_asking(&mut self, from: u64, asking: bool) {
        self.send(message::ASKING, &Fields::default().number(from).number(asking.into()).0);
    }

    // 出さなくなった子に、文書を片付けさせる
    fn park(&mut self, mut task: Task) {
        task.amend = None;
        task.leaving = Some(kingy::ticks());
        task.send(message::LEAVE, &[]);
        task.desk.leave();
        self.parked.push(task);
        while self.parked.iter().filter(|task| !task.desk.saving()).count() > LEAVING_MAX
            && let Some(at) = self.parked.iter().position(|task| !task.desk.saving())
        {
            self.parked.remove(at).end();
        }
        if self.parked.len() > PARKED_MAX {
            self.parked.remove(0).end();
            self.send(message::SAVE_FAILED, kingy::tr("Too many files are being downloaded.", "ダウンロードしているファイルが多すぎます").as_bytes());
        }
    }

    // 引き継いだ子の知らせ。出す子を入れ替えたら true
    fn follow_coming(&mut self, kind: u8, body: &[u8], app: &mut Frame) -> bool {
        let Some(coming) = &mut self.coming else { return false };
        match kind {
            message::ARRIVED => {
                coming.arrived = true;
                return self.enter(app);
            }
            message::HAND_OVER => self.hand_on(body, app),
            message::HAND_BACK => self.abandon(app, Reader(body).number() == Some(1), false),
            message::ASK if coming.asked.is_none() => {
                coming.asked = Asked::decode(body).map(|asked| (asked, Question::default()));
                let from = coming.from;
                self.tell_asking(from, true);
            }
            _ => {}
        }
        false
    }

    // 文書ができていれば、出す子を入れ替える。入れ替えたら true
    fn enter(&mut self, app: &mut Frame) -> bool {
        if !self.arrived() || self.pending.as_ref().is_some_and(|pending| !late(pending.since)) {
            return false;
        }
        self.drop_question(app);
        let Some(coming) = self.coming.take() else { return false };
        self.swap(coming.task);
        if let Some((kind, body)) = self.pending.take().and_then(|pending| pending.to) {
            self.command(kind, &body);
        }
        true
    }

    fn arrived(&self) -> bool {
        self.coming.as_ref().is_some_and(|coming| coming.arrived)
    }

    // 出していない子の知らせ。終わった子は捨てる
    fn follow_parked(&mut self, buf: &mut [u8], until: u64) {
        'tasks: for mut task in core::mem::take(&mut self.parked) {
            loop {
                match task.receive(buf, until) {
                    Some(Told::Gone) => continue 'tasks,
                    Some(Told::Busy) => {
                        self.busy = true;
                        break;
                    }
                    None => break,
                    Some(Told::Message(message::LEFT, body)) => {
                        task.leaving = None;
                        if Reader(&body).number() != Some(1) {
                            task.end();
                            continue 'tasks;
                        }
                    }
                    Some(Told::Message(message::STATE, body)) => {
                        task.download = State::decode(&body).unwrap_or_default();
                        if task.download.download.is_empty() && task.leaving.is_none() {
                            task.end();
                            continue 'tasks;
                        }
                    }
                    Some(Told::Message(message::SAVE_FAILED, body)) => self.send(message::SAVE_FAILED, &body[..body.len().min(200)]),
                    Some(Told::Message(..)) => {}
                }
            }
            if task.leaving.is_some_and(late) {
                if !task.download.download.is_empty() {
                    self.send(message::SAVE_FAILED, kingy::tr("The page stopped responding.", "ページが応答しなくなりました").as_bytes());
                }
                task.end();
            } else {
                self.parked.push(task);
            }
        }
        self.release();
    }

    // 次に確かめるまでの時間（ms）
    fn rest(&self) -> f64 {
        if self.busy {
            return 0.0;
        }
        let watch = self.arrived() || self.parked.iter().any(|task| task.leaving.is_some());
        let asked = self.coming.as_ref().and_then(|coming| coming.asked.as_ref()).map_or(f64::INFINITY, |(_, question)| question.rest());
        if watch { asked.min(WATCH_MS) } else { asked }
    }

    fn drop_question(&mut self, app: &mut Frame) {
        if let Some((_, question)) = self.coming.as_mut().and_then(|coming| coming.asked.take()) {
            question.close(app);
        }
    }

    fn tasks(&mut self) -> impl Iterator<Item = &mut Task> {
        self.task.iter_mut().chain(self.coming.iter_mut().map(|coming| &mut coming.task)).chain(&mut self.parked)
    }

    // 引き継いだ子の代わりに、利用者に聞く
    fn ask(&mut self, app: &mut Frame) {
        let Some(Coming { task, from, asked, .. }) = &mut self.coming else { return };
        let Some((what, question)) = asked else { return };
        let Some(button) = question.poll(app, |callback| what.dialog(callback), what.cancel) else { return };
        *asked = None;
        task.send(message::ANSWER, &Fields::default().number(button as u64).0);
        let from = *from;
        self.tell_asking(from, false);
    }

    // 出す子を入れ替える。間に何も出ない時を作らないように、先に新しい方を置く
    fn swap(&mut self, mut task: Task) {
        task.desk.show();
        modal::place_child(task.id, self.placed.clone());
        if let Some(before) = self.task.replace(task) {
            modal::remove_child(before.id);
            kingy::place_child(before.id, &[]);
            self.park(before);
        }
    }

    fn op(&mut self, op: WebviewOp) {
        match op {
            WebviewOp::Navigate(text) => {
                let base = net::parse(&self.state.url);
                if let Some(url) = base.and_then(|base| net::join(&base, &text)).or_else(|| net::parse(&text)) {
                    self.open(&url, message::NAVIGATE, url.as_str().as_bytes());
                }
            }
            WebviewOp::Back => self.command(message::BACK, &[]),
            WebviewOp::Forward => self.command(message::FORWARD, &[]),
            WebviewOp::Reload if self.task.is_none() => {
                if let Some(url) = net::parse(&self.state.url) {
                    let body = format!("{}\0{url}", self.state.limit);
                    self.open(&url, message::REOPEN, body.as_bytes());
                }
            }
            WebviewOp::Reload => self.command(message::RELOAD, &[]),
            WebviewOp::Stop => self.command(message::STOP, &[]),
            WebviewOp::CancelDownload if self.state.download.is_empty() => {
                self.parked.iter_mut().filter(|task| !task.download.download.is_empty()).take(1).for_each(|task| task.send(message::CANCEL_DOWNLOAD, &[]));
            }
            WebviewOp::CancelDownload => self.send(message::CANCEL_DOWNLOAD, &[]),
            WebviewOp::CancelPasskey(id) => self.send(message::CANCEL_PASSKEY, &wire::numbered(id, &[])),
            WebviewOp::ClearData(text) => {
                let Some(url) = net::parse(&text) else { return };
                for task in self.coming.iter_mut().map(|coming| &mut coming.task).chain(&mut self.parked) {
                    task.desk.forget(url.clone());
                    task.send(message::CLEAR_DATA, text.as_bytes());
                }
                if let Some(task) = &mut self.task {
                    task.desk.forget(url);
                    self.command(message::CLEAR_DATA, text.as_bytes());
                } else {
                    files::forget(&url, &self.sessions);
                    self.op(WebviewOp::Reload);
                }
            }
            WebviewOp::Edit(command) => self.send(message::EDIT, command.as_bytes()),
            WebviewOp::Find(to, text) => self.send(
                match to {
                    Find::Here => message::FIND,
                    Find::Next => message::FIND_NEXT,
                    Find::Previous => message::FIND_PREVIOUS,
                },
                text.as_bytes(),
            ),
        }
    }
}

impl Embed {
    fn local(&mut self) -> Option<&mut Page> {
        match &mut self.kind {
            Kind::Local(page) => Some(page),
            Kind::Remote(_) => None,
        }
    }

    // ページの状態。やめたパスキーの要求は、ページが応答しなくても、すぐに見せなくする
    fn state(&mut self) -> State {
        let mut state = match &self.kind {
            Kind::Local(page) => page.state(),
            Kind::Remote(remote) => remote.state(),
        };
        if !state.passkey.is_empty() {
            if state.passkey_id != self.refused && self.quiet.is_some_and(|since| state.passkey_acted <= since) {
                self.refuse(state.passkey_id);
            }
            if state.passkey_id == self.refused {
                state.passkey.clear();
            }
        }
        state
    }

    fn refuse(&mut self, id: u64) {
        self.refused = id;
        self.pass(WebviewOp::CancelPasskey(id));
    }

    fn history(&self) -> String {
        match &self.kind {
            Kind::Local(page) => page.history_json(),
            Kind::Remote(remote) => remote.history.clone(),
        }
    }

    fn op(&mut self, op: WebviewOp) {
        match op {
            WebviewOp::CancelPasskey(_) if !self.told.passkey.is_empty() => {
                self.quiet = Some(kingy::ticks());
                return self.refuse(self.told.passkey_id);
            }
            WebviewOp::CancelPasskey(_) => return,
            WebviewOp::Navigate(_) | WebviewOp::Back | WebviewOp::Forward | WebviewOp::Reload => self.quiet = None,
            _ => {}
        }
        self.pass(op);
    }

    fn pass(&mut self, op: WebviewOp) {
        match &mut self.kind {
            Kind::Local(page) => page.op(op),
            Kind::Remote(remote) => remote.op(op),
        }
    }

    fn navigate(&mut self, to: Visiting) {
        match &mut self.kind {
            Kind::Local(page) => page.open_here(to),
            Kind::Remote(remote) => match to.encode(usize::MAX) {
                Some(text) => remote.open(&to.url, message::VISIT, text.as_bytes()),
                None => remote.open(&to.url, message::NAVIGATE, to.url.as_str().as_bytes()),
            },
        }
    }

    // 子に場所と大きさを伝える
    fn place(&mut self, scale: u32) {
        let Kind::Remote(remote) = &mut self.kind else { return };
        let Some(child) = remote.child() else { return };
        let rect = self.rect;
        let size = (rect[2], rect[3], scale);
        if size != remote.size && rect[2] > 0 && rect[3] > 0 {
            remote.size = size;
            let text = format!("{} {} {}", rect[2], rect[3], scale);
            remote.send(message::SIZE, text.as_bytes());
            if let Some(coming) = &mut remote.coming {
                coming.task.send(message::SIZE, text.as_bytes());
            }
        }
        let clip = |r: [i32; 4]| -> Option<[u32; 4]> {
            let (x0, y0) = (r[0].max(rect[0]).max(0), r[1].max(rect[1]).max(0));
            let (x1, y1) = ((r[0] + r[2]).min(rect[0] + rect[2]), (r[1] + r[3]).min(rect[1] + rect[3]));
            (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
        };
        let mut placed: Vec<[u32; 4]> = Vec::new();
        if let Some(area) = clip(rect) {
            placed.push(area);
            placed.extend(self.covers.iter().filter_map(|&c| clip(c)).take(modal::MAX_COVERS));
        }
        if placed != remote.placed {
            modal::place_child(child, placed.clone());
            remote.placed = placed;
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        modal::set_place(modal::Place::None);
    }
}

impl View {
    // path は USB メモリの中の HTML ファイル（net::mount したパッケージの中身も）。strings/ は同じフォルダから読む
    pub fn open(path: &str) -> Result<View, String> {
        let surface = kingy::surface().ok_or("no surface")?;
        View::start(path, surface, None)
    }

    // 画面に出さずに開く。大きさは画素（倍率 100%）。入力は keys・pointer で渡す
    pub fn open_headless(path: &str, width: usize, height: usize) -> Result<View, String> {
        let mut pixels = vec![0xFFFFFF; width * height];
        let surface = Surface::memory(&mut pixels, width, height, 100);
        View::start(path, surface, Some(Headless { pixels, keys: VecDeque::new(), pointers: VecDeque::new() }))
    }

    fn start(path: &str, surface: Surface, headless: Option<Headless>) -> Result<View, String> {
        let url = net::local_url(path).ok_or_else(|| format!("cannot open {path}"))?;
        let path = path.trim().trim_start_matches('/');
        let base = String::from(&path[..path.rfind('/').map_or(0, |i| i + 1)]);
        let rect = [0, 0, surface.width as i32, surface.height as i32];
        let app = Frame::new(url.clone(), rect, surface.scale as u32, Some(base));
        let logical = (surface.width as u64 * 100 / surface.scale as u64, surface.height as u64 * 100 / surface.scale as u64);
        let mut view = View {
            size: if headless.is_some() { logical } else { kingy::screen_size() },
            outer: if headless.is_some() { None } else { kingy::window_size() },
            opening: None,
            surface,
            app,
            pages: Vec::new(),
            asked: kingy::argument().and_then(Visiting::decode).filter(|_| headless.is_none()),
            focus: None,
            app_focus: None,
            hover: None,
            swipe: Swipe::default(),
            held: None,
            buf: vec![0; 64 << 10],
            focused: headless.is_some() || kingy::focused(),
            overlays: (Vec::new(), 0),
            asking: false,
            headless,
        };
        modal::set_place(match view.headless.as_mut() {
            Some(h) => modal::Place::Memory(h.pixels.as_mut_ptr(), view.surface.width, view.surface.height),
            None => modal::Place::Window,
        });
        view.load(url)?;
        view.opening = view.outer.map(|_| crate::live::now_ms()); // シェルと画面に出さないものには、ウィンドウがない
        Ok(view)
    }

    fn viewport(&self) -> Viewport {
        Viewport { screen: (self.surface.width as u64, self.surface.height as u64), outer: self.outer }
    }

    fn load(&mut self, url: Url) -> Result<(), String> {
        let response = net::fetch(url, |_| {})?;
        self.pages.clear();
        api::clear_overlays();
        (self.focus, self.hover, self.held) = (None, None, None);
        let view = self.viewport();
        self.app.show(response.url, &[], &response.body, HEAP_LIMIT, &view)
    }

    // ウィンドウの大きさが変わっていたら、新しい大きさで並べ直す
    fn resize(&mut self) {
        if self.headless.is_some() {
            return;
        }
        let size = kingy::screen_size();
        if size == self.size {
            return;
        }
        let Some(surface) = kingy::surface() else { return };
        self.size = size;
        self.outer = kingy::window_size();
        self.surface = surface;
        let view = self.viewport();
        let rect = [0, 0, self.surface.width as i32, self.surface.height as i32];
        self.app.place(rect, self.surface.scale as u32, &view);
        for embed in &mut self.pages {
            if let Some(page) = embed.local() {
                page.frame.invalidate();
            }
        }
    }

    // 最初の画面をまだ出さない。スクリプトが window.resizeTo で大きさを決める前の、大きなウィンドウを見せないように、読み込みが終わるのを待つ
    // <k-webview> があれば待たない。子のタスクが描くとウィンドウが出るので、アドレス欄などより先にページだけが見えてしまう
    fn held_back(&self) -> bool {
        let loading = self.app.live.as_ref().is_some_and(|live| live.stats.loaded_ms.is_none());
        loading && self.pages.is_empty() && self.opening.is_some_and(|since| crate::live::now_ms() - since < OPENING_MS)
    }

    // JS・画像の読み込みを進め、変わっていれば描く。入力がない間、繰り返し呼ぶ
    pub fn tick(&mut self) {
        self.resize();
        reap(&mut self.buf);
        let focused = self.headless.is_some() || kingy::focused();
        if focused != self.focused {
            self.focused = focused;
            if let Some(live) = self.app.live.as_mut() {
                live.window_focus(focused);
            }
            self.tell_page(focused);
        }
        let view = self.viewport();
        let mut resized = false;
        if let Some(requests) = self.app.tick(&view) {
            let ratio = self.app.ratio();
            if let Some((width, height)) = requests.resize_to.filter(|_| self.headless.is_none()) {
                let logical = |v: f64| (v.max(0.0) * ratio * 100.0 / self.surface.scale as f64) as u64;
                self.outer = kingy::resize_window(logical(width), logical(height)).or(self.outer);
                resized = true;
            }
            let target = match requests.navigate {
                Some((target, _)) => Url::parse(&target, None).ok(),
                None if requests.reload => Some(self.app.url.clone()),
                None => None,
            };
            if let Some(url) = target {
                let _ = self.load(url);
                return;
            }
        }
        crate::audio::pump();
        self.app.edits(api::take_edits());
        self.app.dialogs(api::take_dialogs());
        self.find_pages();
        for (node, op) in api::take_webview_ops() {
            if let Some(embed) = self.pages.iter_mut().find(|embed| embed.node == node) {
                embed.op(op);
            }
        }
        self.sync_focus();
        self.hold_keys();
        for i in 0..self.pages.len() {
            self.receive(i);
            let Some(page) = self.pages[i].local() else {
                self.tell(i);
                continue;
            };
            // 待たずに進める。届くまでは前のページを動かし続ける
            if page.loading_document() {
                page.step(&view);
            }
            page.pump_download();
            if let Some(requests) = page.frame.tick(&view) {
                page.requests(requests);
            }
            page.follow();
            for popup in core::mem::take(&mut page.popups) {
                self.popup(i, &popup);
            }
            self.tell(i);
        }
        if modal::take_shown() {
            self.app.invalidate();
            for page in self.pages.iter_mut().filter_map(Embed::local) {
                page.frame.invalidate();
            }
            self.overlays = (Vec::new(), u8::MAX); // 伝え直す
        }
        let pages_draw = self.pages.iter_mut().any(|embed| embed.local().is_some_and(|page| page.frame.needs_draw()));
        // 大きさを変えたばかりなら、次の tick で並べ直してから出す
        let hold = self.held_back() || self.opening.is_some() && resized;
        if !hold && (self.app.needs_draw() || pages_draw) {
            self.opening = None;
            self.sync_overlays(true);
            self.draw();
        }
        self.sync_overlays(false);
    }

    // 次に tick が要るまでの時間（ms）
    fn rest(&mut self) -> f64 {
        let pumps = [crate::audio::rest(), crate::ai::rest(), crate::update::rest(), crate::unpack::rest()];
        let app = match self.opening.filter(|_| self.held_back()) {
            Some(since) => self.app.rest_unseen().min(since + OPENING_MS - crate::live::now_ms()),
            None => self.app.rest(),
        };
        let pages = self.pages.iter_mut().filter_map(Embed::local).map(|page| page.rest());
        let pages = pages.fold(app, f64::min);
        // 子が受け取りきれていない分は、すぐ続きを送る
        let sending = self.pages.iter().any(|embed| matches!(&embed.kind, Kind::Remote(remote) if remote.sending()));
        if api::exiting() {
            return 0.0;
        }
        let remotes = self.pages.iter().filter_map(|embed| match &embed.kind {
            Kind::Remote(remote) => Some(remote.rest()),
            Kind::Local(_) => None,
        });
        let ended = if ENDED.get().is_empty() { f64::INFINITY } else { WATCH_MS };
        pumps.into_iter().chain(remotes).chain([ended]).fold(if sending { pages.min(1.0) } else { pages }, f64::min)
    }

    // ダイアログと kingy.overlay の矩形をカーネルに伝える。画面に出した後で呼ぶ。
    // early なら描く前で、新しく透かす矩形があるときだけ伝える（カーネルが、まだ描いていない後ろの絵を写せるように）
    fn sync_overlays(&mut self, early: bool) {
        if self.headless.is_some() {
            return;
        }
        let ratio = self.app.ratio();
        let pixels = |v: f64| (v * ratio).max(0.0) as u32;
        let list = &api::overlays()[..api::overlays().len().min(7)]; // 8 つのうち 1 つはダイアログの分
        let mut areas: Vec<[u32; 4]> = list
            .iter()
            .map(|&([x, y, w, h], _)| [pixels(x), pixels(y), pixels(x + w) - pixels(x), pixels(y + h) - pixels(y)])
            .collect();
        let glass = list.iter().enumerate().fold(0u8, |bits, (i, &(_, glass))| bits | (glass as u8) << i);
        let fresh = |i: usize| glass >> i & 1 != 0 && !(0..self.overlays.0.len()).any(|j| self.overlays.1 >> j & 1 != 0 && self.overlays.0[j] == areas[i]);
        if early && !(0..areas.len()).any(fresh) {
            return;
        }
        if let Some(rect) = self.app.dialog_rect() {
            areas.push(rect.map(|v| v.max(0) as u32));
        }
        if (&areas, glass) != (&self.overlays.0, self.overlays.1) {
            kingy::set_overlays(&areas, glass);
            self.overlays = (areas, glass);
        }
    }

    // 子のタスクからの知らせを受け取る
    fn receive(&mut self, index: usize) {
        // 知らせが続いても、入力を受け付けられるように、時間を区切る
        let budget = kingy::ticks_per_second() / BUDGET;
        let Kind::Remote(remote) = &mut self.pages[index].kind else { return };
        remote.busy = false;
        let until = kingy::ticks() + budget;
        remote.follow_parked(&mut self.buf, until);
        // 引き継いだ子からは、ファイルの頼みと、移動の様子だけを聞く
        let mut swapped = false;
        while let Some(coming) = remote.coming.as_mut().filter(|coming| !coming.arrived)
            && let Some(told) = coming.task.receive(&mut self.buf, until)
        {
            match told {
                Told::Gone => remote.lose_coming(&mut self.app),
                Told::Busy => {
                    remote.busy = true;
                    break;
                }
                Told::Message(kind, body) => swapped |= remote.follow_coming(kind, &body, &mut self.app),
            }
        }
        swapped |= remote.enter(&mut self.app);
        remote.ask(&mut self.app);
        if swapped && self.focus == Some(index) {
            modal::focus_child(self.child());
            self.tell_page(self.focused);
        }
        let until = kingy::ticks() + budget;
        loop {
            let Kind::Remote(remote) = &mut self.pages[index].kind else { return };
            let told = remote.task.as_mut().and_then(|task| task.receive(&mut self.buf, until));
            if matches!(told, Some(Told::Gone)) {
                remote.lose();
            }
            match told {
                _ if core::mem::take(&mut remote.lost) => {
                    remote.drop_coming(&mut self.app);
                    self.app.stirred = true;
                    let node = self.pages[index].node;
                    if self.focus == Some(index) {
                        self.focus = None;
                    }
                    self.app.invalidate();
                    if let Some(live) = self.app.live.as_mut() {
                        live.fire(node, "crash");
                    }
                    return;
                }
                Some(Told::Busy) => {
                    remote.busy = true;
                    return;
                }
                None | Some(Told::Gone) => return,
                Some(Told::Message(kind, body)) => {
                    self.app.stirred = true;
                    let body = &body[..];
                    match kind {
                        message::STATE => {
                            if let Some(state) = State::decode(body) {
                                remote.show_state(state);
                            }
                        }
                        message::HISTORY => remote.history = String::from_utf8_lossy(body).into_owned(),
                        message::KEY => {
                            if let Some((key, mods, numpad)) = page::decode_key(body) {
                                self.app.key(key, mods, numpad);
                            }
                        }
                        message::SWIPE => self.app.swiped(if body == b"0" { Key::Left } else { Key::Right }),
                        message::HAND_OVER => {
                            remote.hand_over(body, &mut self.app);
                        }
                        message::AMEND => remote.amend(body),
                        message::DROP => remote.drop_coming(&mut self.app),
                        message::SYNCED => {
                            let number = Reader(body).number();
                            remote.pending.take_if(|pending| Some(pending.number) == number);
                            remote.busy |= remote.arrived();
                        }
                        message::PRESSED => self.set_focus(Some(index)),
                        message::POPUP => self.popup(index, &String::from_utf8_lossy(body)),
                        _ => {}
                    }
                }
            }
        }
    }

    // ページに頼まれたものを、新しいウィンドウで開く。利用者が使っているページの頼みだけを受ける。開けなければ、同じ場所に出す
    fn popup(&mut self, index: usize, text: &str) {
        if self.focus != Some(index) {
            return;
        }
        // 子のタスクの文字は、読めた分だけを書き直して渡す
        let Some(to) = Visiting::decode(text) else { return };
        let Some(text) = to.encode(LAUNCH_MAX) else { return };
        if self.headless.is_some() || !self.launch(&text) {
            self.pages[index].navigate(to);
        }
    }

    // 新しいウィンドウを開く。開けなければ false。足りないと分かっていれば、起動の失敗を画面に出さないように、頼む前にやめる
    fn launch(&self, text: &str) -> bool {
        let (used, all) = kingy::memory();
        let mut tasks = [kingy::Process::EMPTY; 16];
        let tasks = kingy::processes(&mut tasks);
        let windows = tasks.iter().filter(|task| task.name() == POPUP_APP && !task.service && task.caller.is_none()).count();
        all.saturating_sub(used) >= MEMORY_MIN && tasks.len() < 16 && windows < WINDOWS && kingy::launch(POPUP_APP, text).is_ok()
    }

    // アプリのダイアログを出している間は、キーをページに渡さない（ページを押すと、キーの送り先がそこへ移る）
    fn hold_keys(&mut self) {
        let held = self.headless.is_none() && self.app.dialog_rect().is_some();
        if held {
            kingy::focus_child(0);
        } else if self.asking {
            modal::focus_child(self.child());
        }
        self.asking = held;
    }

    // キーを渡す子（0 なら、このタスク）
    fn child(&self) -> u64 {
        match self.focus.map(|i| &self.pages[i].kind) {
            Some(Kind::Remote(remote)) => remote.child().unwrap_or(0),
            _ => 0,
        }
    }

    // アプリの文書のフォーカスが <k-webview> に移ったら、キーをそのページに渡す
    fn sync_focus(&mut self) {
        let now = self.app.focused();
        if now == self.app_focus {
            return;
        }
        self.app_focus = now;
        let target = now.and_then(|node| self.pages.iter().position(|embed| embed.node == node));
        if target.is_some() || self.focus.is_some_and(|i| Some(self.pages[i].node) != now) {
            self.set_focus(target);
        }
    }

    // アプリの文書の <k-webview> を探して、ページの場所を合わせる
    fn find_pages(&mut self) {
        let scale = self.surface.scale as u32;
        let view = self.viewport();
        // アプリのダイアログと変換の候補は、どのページよりも手前に出す（数の上限で落ちないように、先頭に置く）
        let front: Vec<[i32; 4]> = self.app.dialog_rect().into_iter().chain(self.app.candidate_rect()).collect();
        let found: Vec<(NodeId, Option<[i32; 4]>, Option<String>, Vec<[i32; 4]>)> = {
            let screen = self.app.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            let (across, scroll) = (self.app.scroll_x, self.app.scroll as i32);
            let layers = screen.layers();
            doc.descendants(doc.root())
                .filter(|&n| doc.kind(n) == NodeKind::Element && doc.atoms().name(doc.tag(n)) == "k-webview")
                .map(|n| {
                    let rect = screen.rect(n).map(|r| [r.x - across, r.y - scroll, r.w, r.h]).filter(|r| r[2] > 0 && r[3] > 0);
                    let src = doc.attr(n, names::SRC).map(String::from);
                    // 祖先でない、z-index が正の要素は手前に出る
                    let ancestor = |root: NodeId| core::iter::successors(doc.parent(n), |&a| doc.parent(a)).any(|a| a == root);
                    let layers = layers
                        .iter()
                        .filter(|(root, ..)| !ancestor(*root))
                        .flat_map(|(_, _, rects)| rects.iter().map(|r| [r.x - across, r.y - scroll, r.w, r.h]));
                    let covers = front.iter().copied().chain(layers).collect();
                    (n, rect, src, covers)
                })
                .collect()
        };
        // なくなったものを捨てる（子のタスクは終わらせる）
        let before = self.pages.len();
        let focused = self.focus.map(|i| self.pages[i].node);
        for embed in self.pages.iter_mut().filter(|embed| !found.iter().any(|(n, ..)| *n == embed.node)) {
            if let Kind::Remote(remote) = &mut embed.kind {
                let coming = remote.coming.take().map(|coming| coming.task);
                remote.task.take().into_iter().chain(coming).chain(remote.parked.drain(..)).for_each(Task::end);
            }
        }
        self.pages.retain(|embed| found.iter().any(|(n, ..)| *n == embed.node));
        if self.pages.len() != before {
            self.focus = focused.and_then(|node| self.pages.iter().position(|embed| embed.node == node));
            (self.hover, self.held) = (None, None);
            self.app.invalidate();
        }
        for (node, rect, src, covers) in found {
            let index = match self.pages.iter().position(|embed| embed.node == node) {
                Some(index) => index,
                None => {
                    let kind = if self.headless.is_some() || kingy::HOST {
                        Kind::Local(Page::new(scale))
                    } else {
                        api::exit_later();
                        Kind::Remote(Remote::new())
                    };
                    self.pages.push(Embed { node, src: None, rect: [0, 0, 0, 0], covers: Vec::new(), told: State::default(), refused: 0, quiet: None, kind });
                    self.pages.len() - 1
                }
            };
            let embed = &mut self.pages[index];
            let rect = rect.unwrap_or([0, 0, 0, 0]);
            let moved = covers != embed.covers || rect != embed.rect;
            (embed.covers, embed.rect) = (covers, rect);
            if let Kind::Local(page) = &mut embed.kind {
                if moved {
                    page.frame.invalidate();
                }
                page.frame.place(rect, scale, &view);
            }
            embed.place(scale);
            if src != embed.src {
                embed.src = src.clone();
                if let Some(url) = src.as_deref().filter(|s| !s.is_empty()).and_then(net::parse) {
                    // 頼まれて起動したなら、URL が書き直されていても、利用者が開いたことにはしない
                    embed.navigate(match self.asked.take() {
                        Some(asked) => Visiting { url, ..asked },
                        None => Visiting::user(url),
                    });
                }
            }
        }
    }

    // ページの状態を <k-webview> の属性に書き、変わったことを知らせる
    fn tell(&mut self, index: usize) {
        let page = &mut self.pages[index];
        api::set_history(page.node, Some(page.history()));
        let state = page.state();
        if state == page.told {
            return;
        }
        let node = page.node;
        let link_changed = state.link != page.told.link;
        let changed = State { link: String::new(), ..state.clone() } != State { link: String::new(), ..page.told.clone() };
        page.told = state.clone();
        self.app.stirred = true;
        let progress = state.progress.to_string();
        let (downloading, passkey) = (!state.download.is_empty(), !state.passkey.is_empty());
        let (downloaded, size, rate) = (state.downloaded.to_string(), state.download_size.to_string(), state.download_rate.to_string());
        let site = net::parse(&state.url).and_then(|url| url.host().map(|host| String::from(guard::site(host))));
        let attrs: [(&str, Option<&str>); 19] = [
            ("url", Some(&state.url)),
            ("site", site.as_deref()),
            ("pagetitle", Some(&state.title)),
            ("loading", state.loading.then_some("")),
            ("progress", Some(&progress)),
            ("cangoback", state.back.then_some("")),
            ("cangoforward", state.forward.then_some("")),
            ("secure", Some(state.secure.as_str())),
            ("link", (!state.link.is_empty()).then_some(state.link.as_str())),
            ("download", downloading.then_some(state.download.as_str())),
            ("canfind", state.findable.then_some("")),
            ("blocked", state.blocked.then_some("")),
            ("found", Some(state.found.as_str()).filter(|found| !found.is_empty())),
            ("passkey", passkey.then_some(state.passkey.as_str())),
            ("passkeysite", passkey.then_some(state.passkey_site.as_str())),
            ("passkeycode", passkey.then_some(state.passkey_code.as_str())),
            ("downloaded", downloading.then_some(downloaded.as_str())),
            ("downloadsize", downloading.then_some(size.as_str())),
            ("downloadrate", downloading.then_some(rate.as_str())),
        ];
        self.app.screen.borrow_mut().edit(node, |doc| {
            for (name, value) in attrs {
                let atom = doc.atom(name);
                match value {
                    Some(value) if doc.attr(node, atom) != Some(value) => doc.set_attr(node, atom, value),
                    None if doc.attr(node, atom).is_some() => {
                        doc.remove_attr(node, atom);
                    }
                    _ => {}
                }
            }
        });
        if let Some(live) = self.app.live.as_mut() {
            if changed {
                live.fire(node, "change");
            }
            if link_changed {
                live.fire(node, "linkhover");
            }
        }
    }

    fn draw(&mut self) {
        let (width, height, stride) = (self.surface.width, self.surface.height, self.surface.stride);
        let pixels = self.surface.pixels();
        let mut shown = self.app.draw_doc(pixels, stride);
        let lidded = self.app.popped();
        for embed in &mut self.pages {
            let covers = embed.covers.clone();
            let Some(page) = embed.local() else { continue };
            // アプリの文書が描き直した所は、ページも描き直す
            if let Some(rect) = shown {
                page.frame.repaint(pixels, rect);
            }
            if page.frame.rect[2] <= 0 || page.frame.rect[3] <= 0 {
                continue;
            }
            page.frame.lidded = !covers.is_empty() || lidded;
            let drawn = page.frame.draw(pixels, width, height, stride);
            let touched = union(drawn, shown.and_then(|rect| intersect(rect, page.frame.rect)));
            // 手前に出るアプリの文書を描き戻す
            if let Some(touched) = touched {
                for &cover in &covers {
                    if let Some(rect) = intersect(cover, touched) {
                        self.app.repaint(pixels, rect);
                    }
                }
            }
            shown = union(shown, drawn);
        }
        // 部品の下を描き直した所は、ページも描き直す（部品が変わった所をまとめて描き直すので、ページにかかることがある）
        let covers: Vec<[i32; 4]> = self.pages.iter().filter(|embed| matches!(embed.kind, Kind::Local(_))).flat_map(|embed| embed.covers.iter().copied()).collect();
        let pages = &mut self.pages;
        let kit = self.app.draw_kit_over(&covers, pixels, width, height, stride, |pixels, rect| {
            for page in pages.iter_mut().filter_map(Embed::local) {
                page.frame.repaint(pixels, rect);
            }
        });
        shown = union(shown, kit);
        if let Some([x, y, w, h]) = shown {
            let (x0, y0) = (x.max(0), y.max(0));
            let (x1, y1) = ((x + w).min(width as i32), (y + h).min(height as i32));
            if x1 > x0 && y1 > y0 {
                self.surface.present(x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize);
            }
        }
    }

    // 画面の at にあるページ（手前にアプリの文書が出ていなければ）
    fn page_at(&self, at: Point) -> Option<usize> {
        self.pages.iter().position(|embed| matches!(embed.kind, Kind::Local(_)) && inside(embed.rect, at) && !embed.covers.iter().any(|&cover| inside(cover, at)))
    }

    fn mods(&self) -> (bool, bool) {
        (modal::keyboard().shift_pressed(), modal::keyboard().ctrl_pressed())
    }

    // たまっているキーとマウスの入力を渡す
    pub fn input(&mut self) {
        while let Some(code) = self.headless.as_mut().map_or_else(kingy::get_key_code, |h| h.keys.pop_front().map(u16::from)) {
            if let Some(key) = modal::keyboard().process(code) {
                self.key(key);
            }
        }
        let mut moved = None;
        while let Some(event) = self.headless.as_mut().map_or_else(modal::pointer_event, |h| modal::late_pointer().or_else(|| h.pointers.pop_front())) {
            let scale = self.surface.scale as i64;
            let px = |v: i64| (v * scale / 100) as i32;
            if let Some(scroll) = kingy::scroll_event(event) {
                if let Some((at, buttons)) = moved.take() {
                    self.pointer_move(Some(at), buttons);
                }
                let (at, mods) = (Point { x: px(scroll.x), y: px(scroll.y) }, self.mods());
                let target = self.page_at(at);
                let mut swipe = core::mem::take(&mut self.swipe);
                let key = swipe.scroll(self.frame(target), &Turn::fine(at, &scroll), mods);
                self.swipe = swipe;
                if let Some(key) = key {
                    self.app.swiped(key);
                }
                continue;
            }
            let Some(pointer) = kingy::pointer_event(event) else { break };
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            let buttons = i32::from(pointer.left) | i32::from(pointer.right) << 1;
            if pointer.kind == PointerKind::Move {
                moved = Some((at, buttons)); // 続けて届いた動きは、最後のものだけ伝える
                continue;
            }
            if let Some((at, buttons)) = moved.take() {
                self.pointer_move(Some(at), buttons);
            }
            self.pointer(pointer.kind, at);
        }
        if let Some((at, buttons)) = moved {
            self.pointer_move(Some(at), buttons);
        }
    }

    fn frame(&mut self, target: Option<usize>) -> &mut Frame {
        match target.and_then(|i| match &mut self.pages[i].kind {
            Kind::Local(page) => Some(page),
            Kind::Remote(_) => None,
        }) {
            Some(page) => &mut page.frame,
            None => &mut self.app,
        }
    }

    fn pointer_move(&mut self, at: Option<Point>, buttons: i32) {
        let target = match (self.held, at) {
            (Some(held), _) => held,
            (None, Some(at)) => self.page_at(at),
            (None, None) => None,
        };
        if at.is_none() || target != self.hover {
            // 前にいた所からは出たことにする
            let before = self.hover;
            self.frame(before).pointer_move(None, 0);
        }
        self.hover = target;
        if at.is_some() {
            self.frame(target).pointer_move(at, buttons);
        }
    }

    fn pointer(&mut self, kind: PointerKind, at: Point) {
        let mods = self.mods();
        match kind {
            PointerKind::Down(_) => {
                let target = self.held.unwrap_or_else(|| self.page_at(at));
                self.held = Some(target);
                self.set_focus(target);
                self.frame(target).pointer(kind, at, mods);
            }
            PointerKind::Up(_) => {
                let target = self.held.unwrap_or_else(|| self.page_at(at));
                self.frame(target).pointer(kind, at, mods);
                if !self.frame(target).holding() {
                    self.held = None;
                }
            }
            PointerKind::Wheel(_) => {
                let target = self.page_at(at);
                self.frame(target).pointer(kind, at, mods);
            }
            PointerKind::Leave => self.pointer_move(None, 0),
            PointerKind::Move => {}
        }
    }

    // キーを渡すページに、キーを受けるようになったか、受けなくなったかを伝える
    fn tell_page(&mut self, on: bool) {
        let Some(i) = self.focus else { return };
        match &mut self.pages[i].kind {
            Kind::Local(page) if on => page.frame.refocus(),
            Kind::Local(page) => page.frame.blur(),
            Kind::Remote(remote) => remote.send(if on { message::FOCUS } else { message::BLUR }, &[]),
        }
    }

    // キーを渡す先を決める。ページなら、アプリの文書ではその <k-webview> にフォーカスを置く
    fn set_focus(&mut self, target: Option<usize>) {
        if target == self.focus {
            return;
        }
        self.tell_page(false);
        self.focus = target;
        if self.headless.is_none() {
            modal::focus_child(self.child());
        }
        if let Some(i) = target {
            self.tell_page(self.focused);
            let node = self.pages[i].node;
            self.app.focus_node(Some(node));
            self.app_focus = Some(node);
        }
    }

    fn key(&mut self, key: Key) {
        let mods = (modal::keyboard().shift_pressed(), modal::keyboard().ctrl_pressed(), modal::keyboard().alt_pressed());
        let numpad = modal::keyboard().numpad();
        if let Some(page) = self.focus.and_then(|i| self.pages[i].local()) {
            if !page::reserved(key, mods) && page.frame.key(key, mods, numpad) {
                return;
            }
        }
        self.app.key(key, mods, numpad);
        // キーで頼まれた編集は、次のキーより先にする
        self.app.edits(api::take_edits());
    }

    // 画面に出さずに動かしているときの入力。次の input で渡す
    pub fn feed_keys(&mut self, codes: &[u8]) {
        if let Some(h) = self.headless.as_mut() {
            h.keys.extend(codes);
        }
    }

    pub fn feed_pointer(&mut self, event: u64) {
        if let Some(h) = self.headless.as_mut() {
            h.pointers.push_back(event);
        }
    }

    // 画面に出さずに動かしているときの絵（幅・高さ・0x00RRGGBB の画素）
    pub fn pixels(&self) -> Option<(usize, usize, &[u32])> {
        self.headless.as_ref().map(|h| (self.surface.width, self.surface.height, &h.pixels[..]))
    }

    // アプリのページでスクリプトを動かす（test.rs）
    pub fn evaluate(&mut self, script: &str) -> Result<String, String> {
        self.app.live.as_mut().ok_or_else(|| String::from("the page is not running"))?.evaluate(script)
    }

    // アプリの console に出た文（エラーも含む）
    pub fn console(&self) -> String {
        self.app.live.as_ref().map_or_else(String::new, crate::live::Live::console_text)
    }

    // 子がまだ書いていないものを、少しだけ待って書く
    fn close(&mut self) {
        let (start, second) = (kingy::ticks(), kingy::ticks_per_second());
        let until = start + second * CLOSING;
        let remotes = self.pages.iter_mut().filter_map(|embed| if let Kind::Remote(remote) = &mut embed.kind { Some(remote) } else { None });
        let mut tasks: Vec<&mut Task> = remotes.flat_map(Remote::tasks).collect();
        tasks.iter_mut().for_each(|task| task.send(message::CLOSE, &[]));
        while !tasks.is_empty() && kingy::ticks() < until {
            tasks.retain_mut(|task| {
                loop {
                    match task.receive(&mut self.buf, until) {
                        Some(Told::Message(message::CLOSED, _) | Told::Gone) => return false,
                        Some(Told::Message(..)) => {}
                        Some(Told::Busy) | None => return kingy::ticks() < task.heard.max(start) + second,
                    }
                }
            });
            if !tasks.is_empty() {
                kingy::wait(1);
            }
        }
    }

    // 閉じられるまで動かす
    pub fn run(mut self) -> ! {
        loop {
            if api::exiting() || modal::close_requested() && self.app.live.as_mut().is_none_or(crate::live::Live::before_unload) {
                self.close();
                drop(self);
                kingy::exit(0);
            }
            self.input();
            self.tick();
            crate::live::sleep(self.rest());
        }
    }
}

pub(crate) fn intersect(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}
