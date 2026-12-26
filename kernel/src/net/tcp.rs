// TCP: 順番どおり・取りこぼしなく届ける。接続は全部のアプリを合わせて MAX 本まで
//   送ったデータには番号（seq）を振り、相手は「ここまで受け取った」（ack）を返す。返ってこなければ送り直す
//   届いたデータは接続ごとの受信バッファに溜めて、アプリが取りに来たら渡す
//   送るデータは送信バッファに写して、相手の窓と混み具合（cwnd）が許す分だけ送り、アプリには待たずに戻る。
//   残りは ack が届くたびに送る。同じ ack が続くか、ack が来なければ送り直す（NewReno）
//   アプリが閉じた後も、残りを送り終えるまで接続を残す（left）
//   フレームはタイマー割り込みの中で届くので、接続（Conn）は割り込みを止めている間だけ触る
use super::{Ip, Mac, dns, ipv4};
use crate::{entropy, memory};

const FIN: u8 = 0x01; // もう送るものはない
const SYN: u8 = 0x02; // つなぎたい
const RST: u8 = 0x04; // 強制終了
const PSH: u8 = 0x08; // すぐ渡して
const ACK: u8 = 0x10; // ack の欄が有効
const HEADER_SIZE: usize = 20;
const MAX_HEADER: usize = 60; // オプションを付けたときの最大
const MSS: usize = 1460; // 1回に送る最大の量（1500 - IPのヘッダ - TCPのヘッダ）
const BUFFER_PAGES: [usize; 3] = [256, 64, 16]; // 受信バッファの大きさ（1MB。借りられなければ小さくする）。2の累乗にする
const SEND_PAGES: [usize; 3] = [32, 4, 1]; // 送信バッファの大きさ（128KB）。2の累乗にする
const RTO: u64 = 1000;  // ack を待つ時間（ms）。過ぎたら送り直す
const CONNECT: u64 = 6000; // つながるのを待つ時間（ms）
const RETRIES: u8 = 5;  // 返事がないまま送り直す回数の上限。超えたら切れたとみなす
const LINGER: u64 = 60_000; // アプリが閉じた後、残りを受け取ってもらえないまま待つ時間（ms）
const FIRST_CWND: usize = 10 * MSS; // つないですぐに、ack を待たずに送る量
const BURST: usize = 8; // 続けて送るセグメントの数。割り込みを止めたまま、長く送り続けないため
const DUPLICATES: u8 = 3; // 同じ ack がこの回数続いたら、その番号のデータがなくなったとみなす
const LIT_MS: u64 = 150; // 最後にセグメントが動いてからこの間は「通信中」とみなす
const WINDOW_SHIFT: u8 = 5; // 窓の欄は 16bit しかないので、2^5 で割った数を伝える（ウィンドウスケール）
const AHEAD: usize = 64;    // 順番より先に届いたかたまりを覚えておける数
const SACK_BLOCKS: usize = 4; // 1回の ack で伝えられる「先に届いたかたまり」の数
pub const MAX: usize = 24;     // 同時に開ける接続の数
pub const LIGHTS: usize = 8;   // 上のバーのランプの数
const PORTS: u16 = 16384;      // こちら側のポートは 49152 から PORTS 個の中から選ぶ

#[derive(Clone, Copy, PartialEq)]
enum State {
    Closed,
    SynSent, // つなごうとしている（SYN を送る前も含む）
    Established,
}

// 上のバーに出す、接続の状態。1 つのランプが LIGHTS 本おきの接続を表す（一番動いているものを出す）
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Light {
    Free, // 使っていない
    Open, // つながっているが、今は何も動いていない
    Busy, // 送ったり受け取ったりしている
}

pub enum Recv {
    Data(usize), // buf に移した量
    Empty,       // まだ届いていない
    Finished,    // 相手が送り終わった
    Closed,      // 切れた
}

struct Conn {
    used: bool, // アプリが持っている（切れていても、アプリが閉じるまで）
    moved_at: u64, // 最後にセグメントを送った・受け取った時刻（ms）
    state: State,
    remote: Ip,
    remote_port: u16,
    local_port: u16,
    mac: Option<Mac>, // 次に渡す相手（同じLANの相手か、ルーター）。None ならまだ分からない
    asked_mac: u64,   // それを最後に聞いた時刻
    mss: usize,   // 相手が1回に受け取れる最大の量
    snd_una: u32, // 相手が受け取ったと言ってくれた番号
    snd_nxt: u32, // 次に送る番号（送り直すときは戻る）
    snd_max: u32, // これまでに送った番号の終わり
    snd_end: u32, // 送信バッファにあるデータの終わりの番号（FIN はその次の1つ）
    closing: bool, // データの後に FIN を送る
    left: bool,    // アプリが閉じた。残りを送り終えたら空きにする
    snd_wnd: usize, // 相手が受け取れる量
    snd_shift: u8,  // 相手が伝えてくる窓を割っている桁
    wnd_from: (u32, u32), // 窓を伝えてきたセグメントの (seq, ack)。前後して届いた古い窓を使わないため
    cwnd: usize,     // ack を待たずに送ってよい量（混み具合から決める）
    ssthresh: usize, // cwnd がこれより小さい間は、速く増やす
    duplicates: u8,  // 同じ ack が続けて届いた回数
    recover: u32,    // ここまで ack が来たら、なくなったデータの送り直しは終わり
    recovering: bool,

    // 送信バッファ（輪っか）。番号が snd_una から snd_end までの、まだ ack が来ていないデータを置いておく
    // 番号 n のデータは、(n - start) を大きさで割った余りの位置にある
    out: usize,      // 番地（0 = 借りていない）
    out_size: usize, // 大きさ
    start: u32,      // 最初のデータの番号
    sent_at: u64,    // ack を待っている一番古いデータを送った時刻（ms）
    progress_at: u64, // 最後に、送ったデータを受け取ってもらえた時刻（ms）
    retries: u8,     // 続けて送り直した回数
    rcv_nxt: u32, // 次に受け取るはずの番号
    fin: bool,    // 相手が送り終わった
    fin_at: Option<u32>, // 相手の FIN の番号（それより前のデータがまだ揃っていないとき）

    // 受信バッファ（輪っか）。head から len byte が、順番どおりに揃ってアプリに渡せる分。
    // その後ろの空きが「窓」で、番号が rcv_nxt + n のデータは、空きの先頭から n byte 目に置く
    buf: usize,  // 番地（0 = 借りていない）
    size: usize, // 大きさ
    head: usize,
    len: usize,
    shift: u8,   // 窓の欄に入れるときに割る桁（相手がウィンドウスケールに対応していなければ 0）
    edge: u32,   // 相手に伝えてある窓の右端の番号
    unacked: u8, // まだ ack を返していないセグメントの数

    // 順番より先に届いたかたまり（始まりの番号, 終わりの次の番号）。番号の若い順で、重ならない
    ahead: [(u32, u32); AHEAD],
    ahead_len: usize,
    newest: usize, // 最後に届いたかたまり
    sack: bool,    // 先に届いたかたまりを、相手に伝えてよい（SACK）
}

static mut CONNS: [Conn; MAX] = [Conn::CLOSED; MAX];
static mut NEXT_PORT: u16 = 0; // 次に使うこちら側のポート（49152 からの番号）

// 割り込みを止めた状態で使う
fn conns() -> &'static mut [Conn; MAX] {
    unsafe { &mut *(&raw mut CONNS) }
}

fn conn(id: usize) -> &'static mut Conn {
    &mut conns()[id]
}

// 割り込みを止めて、id 番の接続を触る
fn with<T>(id: usize, f: impl FnOnce(&mut Conn) -> T) -> T {
    super::critical(|| f(conn(id)))
}

// 番号は1周するので、引き算で前後を比べる。a が b より後なら true
fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

// オプションに SACK のかたまりがあるか
fn has_sack(mut options: &[u8]) -> bool {
    while let [kind, rest @ ..] = options {
        options = match (kind, rest) {
            (0, _) => return false,
            (1, _) => rest, // 詰め物
            (5, _) => return true,
            (_, [len, ..]) if *len >= 2 => options.get(*len as usize..).unwrap_or(&[]),
            _ => return false,
        };
    }
    false
}

// バッファを借りる。pages の大きい方から試す。(番地, 大きさ)
fn alloc_buffer(pages: &[usize]) -> Option<(usize, usize)> {
    pages.iter().find_map(|&pages| Some((memory::alloc_contiguous(pages)?, pages * memory::PAGE_SIZE)))
}

fn free_buffer(buf: usize, size: usize) {
    for offset in (0..size).step_by(memory::PAGE_SIZE) {
        memory::free(buf + offset);
    }
}

impl Conn {
    const CLOSED: Conn = Conn {
        used: false,
        moved_at: 0,
        state: State::Closed,
        remote: [0; 4],
        remote_port: 0,
        local_port: 0,
        mac: None,
        asked_mac: 0,
        mss: 0, // 全部 0 にして、カーネルのファイルに場所を取らないようにする（つなぐときに MSS にする）
        snd_una: 0,
        snd_nxt: 0,
        snd_max: 0,
        snd_end: 0,
        closing: false,
        left: false,
        snd_wnd: 0,
        snd_shift: 0,
        wnd_from: (0, 0),
        cwnd: 0,
        ssthresh: 0,
        duplicates: 0,
        recover: 0,
        recovering: false,
        out: 0,
        out_size: 0,
        start: 0,
        sent_at: 0,
        progress_at: 0,
        retries: 0,
        rcv_nxt: 0,
        fin: false,
        fin_at: None,
        buf: 0,
        size: 0,
        head: 0,
        len: 0,
        shift: 0,
        edge: 0,
        unacked: 0,
        ahead: [(0, 0); AHEAD],
        ahead_len: 0,
        newest: 0,
        sack: false,
    };

    // アプリが閉じた。切って、受信バッファを返して、空きにする
    fn release(&mut self) {
        self.shut();
        (self.used, self.left) = (false, false);
    }

    // 相手に知らせて切り、空きにする
    fn cut(&mut self) {
        if self.state == State::Established {
            self.send_segment(RST | ACK, self.ack_seq(), &[]);
        }
        self.release();
    }

    // 切って、バッファを返す
    fn shut(&mut self) {
        self.state = State::Closed;
        free_buffer(self.buf, self.size);
        free_buffer(self.out, self.out_size);
        (self.buf, self.size, self.head, self.len) = (0, 0, 0, 0);
        (self.out, self.out_size) = (0, 0);
    }

    // 送るものの終わりの次の番号（FIN も1つ分の番号を使う）
    fn last(&self) -> u32 {
        self.snd_end.wrapping_add(self.closing as u32)
    }

    // 送信バッファの空き
    fn room(&self) -> usize {
        self.out_size - self.snd_end.wrapping_sub(self.snd_una) as usize
    }

    // 送って、まだ ack が来ていない量
    fn flight(&self) -> usize {
        self.snd_nxt.wrapping_sub(self.snd_una) as usize
    }

    // 送信バッファから、番号 seq から len byte を into に写す
    fn copy_out<'a>(&self, seq: u32, len: usize, into: &'a mut [u8; MSS]) -> &'a [u8] {
        let at = seq.wrapping_sub(self.start) as usize & (self.out_size - 1);
        let first = len.min(self.out_size - at); // バッファの終わりまでの分。残りは先頭から
        unsafe {
            core::ptr::copy_nonoverlapping((self.out + at) as *const u8, into.as_mut_ptr(), first);
            core::ptr::copy_nonoverlapping(self.out as *const u8, into.as_mut_ptr().add(first), len - first);
        }
        &into[..len]
    }

    // 送信バッファに入るだけ data を写して送る。写した量を返す。切れていたら None
    fn queue(&mut self, data: &[u8]) -> Option<usize> {
        if self.state == State::SynSent {
            return Some(0);
        }
        if self.state != State::Established || self.closing {
            return None;
        }
        let n = data.len().min(self.room());
        if n == 0 {
            return Some(0);
        }
        self.start_waiting();
        let at = self.snd_end.wrapping_sub(self.start) as usize & (self.out_size - 1);
        let first = n.min(self.out_size - at);
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), (self.out + at) as *mut u8, first);
            core::ptr::copy_nonoverlapping(data[first..].as_ptr(), self.out as *mut u8, n - first);
        }
        self.snd_end = self.snd_end.wrapping_add(n as u32);
        self.push();
        Some(n)
    }

    // 送るものがなかったなら、ここから ack を待ち始める
    fn start_waiting(&mut self) {
        if self.snd_una == self.last() {
            let now = crate::timer::ticks();
            (self.sent_at, self.progress_at, self.retries) = (now, now, 0);
        }
    }

    // 番号 seq から、最大 max byte を1つのセグメントで送る。データの終わりまで来たら FIN も付ける
    fn transmit(&mut self, seq: u32, max: usize) -> bool {
        let mut segment = [0u8; MSS];
        let left = if after(self.snd_end, seq) { self.snd_end.wrapping_sub(seq) as usize } else { 0 };
        let len = left.min(max).min(self.mss);
        let fin = self.closing && len == left;
        self.copy_out(seq, len, &mut segment);
        let flags = if fin { ACK | PSH | FIN } else { ACK | PSH };
        if !self.send_segment(flags, seq, &segment[..len]) {
            return false;
        }
        let end = seq.wrapping_add(len as u32 + fin as u32);
        if after(end, self.snd_nxt) {
            self.snd_nxt = end;
        }
        if after(end, self.snd_max) {
            self.snd_max = end;
        }
        true
    }

    // 相手の窓と cwnd が許すだけ送る。送れなかった分は、次の ack か flush で送る。
    // 送り終わるまで戻らない無線のドライバもあるので、BURST 個ごとに、かかった時間の半分だけ休む。
    // 休みの後は、待っているほかの接続が先に送る
    fn push(&mut self) {
        static mut REST: (u64, u64) = (0, 0); // 休み始めた時刻と長さ（TSC）
        static mut LAST: usize = 0; // 最後に BURST 個を送った接続の番号
        let start = entropy::rdtsc();
        let (since, length) = unsafe { REST };
        if start.wrapping_sub(since) < length {
            return;
        }
        let first = (&raw const CONNS).cast::<Conn>();
        let me = (self as *const Conn as usize - first as usize) / size_of::<Conn>();
        let last = unsafe { LAST };
        // LAST の次から順に見て、自分より前に送れる接続があれば譲る（flush が 1ms ごとに呼ぶ）
        if (1..=MAX).map(|i| (last + i) % MAX).take_while(|&i| i != me).any(|i| unsafe { &*first.add(i) }.sendable().is_some()) {
            return;
        }
        for _ in 0..BURST {
            if !self.push_segment() {
                return;
            }
        }
        let now = entropy::rdtsc();
        unsafe { (REST, LAST) = ((now, now.wrapping_sub(start) / 2), me) };
    }

    // 続きを今送れるなら、送ってよい量（FIN だけなら 0 のこともある）
    fn sendable(&self) -> Option<usize> {
        if self.state != State::Established || !after(self.last(), self.snd_nxt) {
            return None;
        }
        let flight = self.flight();
        let left = if after(self.snd_end, self.snd_nxt) { self.snd_end.wrapping_sub(self.snd_nxt) as usize } else { 0 };
        let room = self.snd_wnd.min(self.cwnd).saturating_sub(flight);
        // 小さく切って送らないように、窓が十分に開くのを待つ
        (room >= left.min(self.mss) || (flight == 0 && room > 0)).then_some(room)
    }

    // 続きを1つ送る。今は送るものがないか、送れなければ false
    fn push_segment(&mut self) -> bool {
        let Some(room) = self.sendable() else {
            return false;
        };
        if self.flight() == 0 {
            self.sent_at = crate::timer::ticks();
        }
        self.transmit(self.snd_nxt, room)
    }

    // つながるまで、間隔を延ばしながら SYN を送る。IPアドレスをもらっている間は待つ
    fn dial(&mut self, now: u64) {
        if self.state != State::SynSent {
            return;
        }
        if super::config().ip == [0; 4] && super::socket::joining() {
            self.progress_at = now;
            return;
        }
        if super::config().ip == [0; 4] || now - self.progress_at >= CONNECT {
            self.state = State::Closed;
            dns::forget_ip(self.remote);
            return;
        }
        if self.mac.is_none() {
            self.mac = ipv4::find_route(self.remote, &mut self.asked_mac);
        }
        if self.mac.is_some() && (self.retries == 0 || now - self.sent_at >= RTO << (self.retries - 1)) {
            self.send_segment(SYN, self.snd_una, &[]);
            (self.sent_at, self.retries) = (now, self.retries + 1);
        }
    }

    // 送信バッファに入れられるようになったか、切れた
    fn writable(&self) -> bool {
        match self.state {
            State::SynSent => false,
            State::Established => self.room() > 0,
            State::Closed => true,
        }
    }

    // ack を待ちすぎたら、受け取ってもらえた所から送り直す。相手の窓が閉じているときは、開いたかを確かめることになる。
    // 返事がないまま送り直しすぎたら切れたとみなす
    fn resend(&mut self, now: u64) {
        if self.state != State::Established || self.snd_una == self.last() || now - self.sent_at < RTO {
            return;
        }
        if self.retries >= RETRIES || (self.left && now - self.progress_at >= LINGER) {
            self.state = State::Closed;
            return;
        }
        if self.snd_wnd > 0 {
            self.ssthresh = (self.flight() / 2).max(2 * self.mss);
            self.cwnd = self.mss;
        }
        (self.recovering, self.duplicates, self.recover) = (false, 0, self.snd_max);
        self.snd_nxt = self.snd_una;
        self.transmit(self.snd_una, self.mss);
        (self.sent_at, self.retries) = (now, self.retries + 1);
    }

    // 届いた ack と窓を見て、続きを送る。empty は、データも FIN も付いていないセグメント。
    // gap は、先に届いたかたまりがあると相手が伝えてきた（SACK）
    fn acknowledged(&mut self, seq: u32, ack: u32, window: usize, empty: bool, gap: bool) {
        if after(ack, self.snd_max) || after(self.snd_una, ack) {
            return; // まだ送っていない番号か、古い ack
        }
        let same_window = window == self.snd_wnd;
        if after(seq, self.wnd_from.0) || (seq == self.wnd_from.0 && !after(self.wnd_from.1, ack)) {
            self.snd_wnd = window;
            self.wnd_from = (seq, ack);
        }
        if window == 0 {
            self.retries = 0; // 窓は閉じているが、相手は動いている
        }
        let acked = ack.wrapping_sub(self.snd_una) as usize;
        if acked > 0 {
            let now = crate::timer::ticks();
            self.snd_una = ack;
            if after(ack, self.snd_nxt) {
                self.snd_nxt = ack;
            }
            (self.sent_at, self.progress_at, self.retries, self.duplicates) = (now, now, 0, 0); // 残りの ack を待ち直す
            if self.recovering && after(self.recover, ack) {
                self.transmit(ack, self.mss); // 次になくなっている所
                self.cwnd = (self.cwnd.saturating_sub(acked) + self.mss).max(self.mss);
            } else if self.recovering {
                self.recovering = false;
                self.cwnd = self.ssthresh;
            } else {
                let grow = if self.cwnd < self.ssthresh { acked } else { (self.mss * self.mss / self.cwnd).max(1) };
                self.cwnd = (self.cwnd + grow).min(self.out_size.max(FIRST_CWND));
            }
        } else if empty && (same_window || gap) && self.flight() > 0 {
            self.duplicates = self.duplicates.saturating_add(1);
            if self.recovering {
                self.cwnd += self.mss; // 1つ届いた分、続きを送れる
            } else if self.duplicates == DUPLICATES && !after(self.recover, ack) {
                self.ssthresh = (self.flight() / 2).max(2 * self.mss);
                self.cwnd = self.ssthresh + DUPLICATES as usize * self.mss;
                (self.recovering, self.recover) = (true, self.snd_max);
                self.transmit(ack, self.mss);
                self.sent_at = crate::timer::ticks();
            }
        }
        self.push();
    }

    // データのないセグメントに付ける番号。相手の窓の外だと捨てられるので、窓の中に収める
    fn ack_seq(&self) -> u32 {
        let edge = self.snd_una.wrapping_add(self.snd_wnd as u32);
        if after(self.snd_max, edge) { edge } else { self.snd_max }
    }

    // アプリが閉じた接続で、もう待つことがない（全部受け取ってもらえたか、切れた）
    fn finished(&self) -> bool {
        self.left && (self.state != State::Established || self.snd_una == self.last())
    }

    // recv が待たずに返せる（データがある・送り終わった・切れた）
    fn readable(&self) -> bool {
        self.len > 0 || self.fin || self.state == State::Closed
    }

    // 相手に伝える窓（あと何byte受け取れるか）。窓の欄に入る数に丸める
    fn window(&self) -> usize {
        ((self.size - self.len) >> self.shift).min(0xFFFF) << self.shift
    }

    fn send_segment(&mut self, flags: u8, seq: u32, data: &[u8]) -> bool {
        let Some(mac) = self.mac else {
            return false;
        };
        let mut header = [0u8; MAX_HEADER];
        let mut header_len = HEADER_SIZE;
        if flags & SYN != 0 {
            // 1回に受け取れる最大の量、ウィンドウスケールの桁、SACK が使えること（1 は詰め物）
            let options = [2, 4, (MSS >> 8) as u8, MSS as u8, 1, 3, 3, WINDOW_SHIFT, 1, 1, 4, 2];
            header[header_len..header_len + options.len()].copy_from_slice(&options);
            header_len += options.len();
        } else if data.is_empty() && self.sack && self.ahead_len > 0 {
            // 先に届いているかたまりを伝える。相手は足りないところだけ送り直せる。最後に届いたものを先頭に書く
            let newest = self.newest.min(self.ahead_len - 1);
            let others = (0..self.ahead_len).filter(|&i| i != newest);
            let count = self.ahead_len.min(SACK_BLOCKS);
            header[header_len..header_len + 4].copy_from_slice(&[1, 1, 5, 2 + 8 * count as u8]);
            header_len += 4;
            for i in core::iter::once(newest).chain(others).take(count) {
                super::put32(&mut header[header_len..], self.ahead[i].0);
                super::put32(&mut header[header_len + 4..], self.ahead[i].1);
                header_len += 8;
            }
        }
        super::put16(&mut header[0..], self.local_port);
        super::put16(&mut header[2..], self.remote_port);
        super::put32(&mut header[4..], seq);
        if flags & ACK != 0 {
            super::put32(&mut header[8..], self.rcv_nxt);
        }
        header[12] = (header_len as u8 / 4) << 4;
        header[13] = flags;
        let window = self.window();
        super::put16(&mut header[14..], (window >> self.shift) as u16);
        let header = &mut header[..header_len];
        let acc = ipv4::pseudo_sum(super::config().ip, self.remote, ipv4::TCP, header_len + data.len());
        let checksum = super::checksum(super::sum(data, super::sum(header, acc)));
        super::put16(&mut header[16..], checksum);
        let sent = ipv4::send_to(mac, self.remote, ipv4::TCP, &[header, data]);
        if sent {
            self.moved_at = crate::timer::ticks();
        }
        if sent && flags & ACK != 0 {
            self.edge = self.rcv_nxt.wrapping_add(window as u32);
            self.unacked = 0;
        }
        sent
    }

    // 「ここまで受け取った」と「あと何byte受け取れるか」を伝える。送れなかったら、次の flush でもう一度送る
    fn ack(&mut self) {
        if !self.send_segment(ACK, self.ack_seq(), &[]) {
            self.unacked = self.unacked.max(1);
        }
    }

    // 相手の SYN に付いてきたオプションを読む
    fn read_options(&mut self, mut options: &[u8]) {
        while let Some(&kind) = options.first() {
            if kind <= 1 {
                if kind == 0 {
                    break; // おしまい
                }
                options = &options[1..]; // 詰め物
                continue;
            }
            let Some(option) = options.get(1).and_then(|&len| options.get(..len as usize)).filter(|o| o.len() >= 2) else {
                break;
            };
            match (kind, &option[2..]) {
                (2, &[high, low]) => self.mss = (u16::from_be_bytes([high, low]) as usize).clamp(64, MSS),
                (3, &[shift]) => (self.shift, self.snd_shift) = (WINDOW_SHIFT, shift.min(14)), // 相手も対応しているときだけ、窓を割って伝える
                (4, []) => self.sack = true,
                _ => {}
            }
            options = &options[option.len()..];
        }
    }

    // 窓の先頭から offset byte 目に data を置く
    fn store(&mut self, offset: usize, data: &[u8]) {
        let start = (self.head + self.len + offset) & (self.size - 1);
        let first = data.len().min(self.size - start); // バッファの終わりまでに入る分。残りは先頭に回す
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), (self.buf + start) as *mut u8, first);
            core::ptr::copy_nonoverlapping(data[first..].as_ptr(), self.buf as *mut u8, data.len() - first);
        }
    }

    // 順番どおりに n byte 揃った。先に届いていたかたまりとつながったら、そこまで進める
    fn advance(&mut self, n: usize) {
        self.len += n;
        self.rcv_nxt = self.rcv_nxt.wrapping_add(n as u32);
        while self.ahead_len > 0 && !after(self.ahead[0].0, self.rcv_nxt) {
            let end = self.ahead[0].1;
            if after(end, self.rcv_nxt) {
                self.len += end.wrapping_sub(self.rcv_nxt) as usize;
                self.rcv_nxt = end;
            }
            self.ahead.copy_within(1..self.ahead_len, 0);
            self.ahead_len -= 1;
            self.newest = self.newest.saturating_sub(1);
        }
        if self.fin_at == Some(self.rcv_nxt) {
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1); // FIN も1つ分の番号を使う
            self.fin = true;
            self.fin_at = None;
        }
    }

    // 順番より先に届いたかたまりを覚える。重なったり隣り合ったりするものは1つにまとめる
    fn remember(&mut self, mut start: u32, mut end: u32) {
        let mut i = 0;
        while i < self.ahead_len {
            let (a, b) = self.ahead[i];
            if after(a, end) {
                break; // ここから先は、もっと後ろのかたまり
            }
            if after(start, b) {
                i += 1; // もっと前のかたまり
                continue;
            }
            if after(start, a) {
                start = a;
            }
            if after(b, end) {
                end = b;
            }
            self.ahead.copy_within(i + 1..self.ahead_len, i);
            self.ahead_len -= 1;
        }
        if self.ahead_len == AHEAD {
            return; // 覚えきれない分は、相手が送り直してくれる
        }
        self.ahead.copy_within(i..self.ahead_len, i + 1);
        self.ahead[i] = (start, end);
        self.ahead_len += 1;
        self.newest = i;
    }

    // この接続宛てのセグメントか
    fn owns(&self, src: Ip, packet: &[u8]) -> bool {
        self.state != State::Closed && src == self.remote
            && super::get16(packet) == self.remote_port && super::get16(&packet[2..]) == self.local_port
    }

    fn receive(&mut self, packet: &[u8]) {
        let seq = super::get32(&packet[4..]);
        let ack = super::get32(&packet[8..]);
        let offset = (packet[12] >> 4) as usize * 4;
        let flags = packet[13];
        let window = super::get16(&packet[14..]) as usize;
        if offset < HEADER_SIZE || offset > packet.len() {
            return;
        }
        let data = &packet[offset..];

        match self.state {
            State::SynSent => {
                if flags & ACK == 0 || ack != self.snd_nxt {
                    return; // こちらの SYN への返事ではない
                }
                if flags & RST != 0 {
                    self.state = State::Closed; // 断られた
                    dns::forget_ip(self.remote);
                } else if flags & SYN != 0 {
                    self.read_options(&packet[HEADER_SIZE..offset]);
                    self.rcv_nxt = seq.wrapping_add(1);
                    self.snd_una = ack;
                    (self.snd_wnd, self.wnd_from) = (window, (seq, ack)); // SYN の窓は割られていない
                    self.state = State::Established;
                    self.ack();
                }
            }
            State::Established => self.receive_segment(seq, ack, window << self.snd_shift, flags, has_sack(&packet[HEADER_SIZE..offset]), data),
            State::Closed => {}
        }
    }

    fn receive_segment(&mut self, seq: u32, ack: u32, window: usize, flags: u8, gap: bool, mut data: &[u8]) {
        let free = self.size - self.len;
        let mut offset = seq.wrapping_sub(self.rcv_nxt) as i32 as isize; // 窓の先頭から数えた位置。負なら、もう受け取った所
        if flags & RST != 0 {
            if offset >= 0 && offset as usize <= free {
                self.state = State::Closed; // 窓の外を指す RST は、古いか偽物なので無視する
            }
            return;
        }
        let fin = flags & FIN != 0;
        if flags & ACK != 0 {
            self.acknowledged(seq, ack, window, data.is_empty() && !fin, gap);
        }
        let fin_at = seq.wrapping_add(data.len() as u32);
        if offset < 0 {
            let old = offset.unsigned_abs();
            if self.fin || old > data.len() || (old == data.len() && !fin) {
                self.ack(); // 新しいものがない（送り直しや、つながっているかの確認）。受け取り済みの番号をもう一度伝える
                return;
            }
            data = &data[old..];
            offset = 0;
        }
        let offset = offset as usize;
        if self.fin || (data.is_empty() && !fin) {
            return; // ack だけのセグメント
        }
        if offset > free || (offset == free && !data.is_empty()) {
            self.ack(); // 窓の外。受け取れる範囲をもう一度伝える
            return;
        }

        // 窓に入る分だけ受け取る。順番がずれていても、窓の中なら置いておく
        let take = data.len().min(free - offset);
        let in_order = offset == 0;
        let steady = in_order && self.ahead_len == 0 && take == data.len() && !fin;
        self.store(offset, &data[..take]);
        if fin && take == data.len() {
            self.fin_at = Some(fin_at);
        }
        if in_order {
            self.advance(take);
        } else if take > 0 {
            let start = self.rcv_nxt.wrapping_add(offset as u32);
            self.remember(start, start.wrapping_add(take as u32));
        }

        // 順番どおりに届いている間は、2つに1回 ack を返す（端数は flush が返す）。
        // そうでないときは毎回すぐ返して、どこが足りないかを相手に早く知らせる
        self.unacked = self.unacked.saturating_add(1);
        if !steady || self.unacked >= 2 {
            self.ack();
        }
    }

    // アプリが読んで空きが増えた。相手が思っている窓の2倍以上になったら知らせる
    // （空きが十分あるうちは、データへの ack で伝わるので送らない）
    fn window_opened(&mut self) {
        if self.state != State::Established || self.fin {
            return;
        }
        let known = (self.edge.wrapping_sub(self.rcv_nxt) as i32).max(0) as usize;
        let window = self.window();
        if window >= known * 2 && window - known >= 2 * MSS {
            self.ack();
        }
    }
}

// IPv4 から呼ばれる（割り込みを止めた状態で呼ぶ）
pub fn receive(src: Ip, packet: &[u8]) {
    if packet.len() < HEADER_SIZE {
        return;
    }
    let acc = ipv4::pseudo_sum(src, super::config().ip, ipv4::TCP, packet.len());
    if super::checksum(super::sum(packet, acc)) != 0 {
        return; // 壊れている
    }
    match conns().iter_mut().enumerate().find(|(_, c)| c.owns(src, packet)) {
        Some((id, c)) => {
            c.moved_at = crate::timer::ticks();
            c.receive(packet);
            super::socket::wake(id);
        }
        None => reset(src, packet),
    }
}

// もうない接続（閉じた後や、アプリが落ちた後）に届いたセグメントには RST を返す。
// 黙って捨てると、相手は FIN やデータを何分も送り直してくる
fn reset(src: Ip, packet: &[u8]) {
    let flags = packet[13];
    let offset = (packet[12] >> 4) as usize * 4;
    if flags & RST != 0 || offset < HEADER_SIZE || offset > packet.len() || super::config().ip == [0; 4] {
        return; // RST に RST は返さない
    }
    let mut header = [0u8; HEADER_SIZE];
    super::put16(&mut header[0..], super::get16(&packet[2..]));
    super::put16(&mut header[2..], super::get16(packet));
    if flags & ACK != 0 {
        super::put32(&mut header[4..], super::get32(&packet[8..])); // 相手が待っている番号
        header[13] = RST;
    } else {
        // SYN と FIN も1つ分の番号を使う
        let len = (packet.len() - offset) as u32 + (flags & SYN != 0) as u32 + (flags & FIN != 0) as u32;
        super::put32(&mut header[8..], super::get32(&packet[4..]).wrapping_add(len));
        header[13] = RST | ACK;
    }
    header[12] = (HEADER_SIZE as u8 / 4) << 4;
    let acc = ipv4::pseudo_sum(super::config().ip, src, ipv4::TCP, HEADER_SIZE);
    let checksum = super::checksum(super::sum(&header, acc));
    super::put16(&mut header[16..], checksum);
    ipv4::send(src, ipv4::TCP, &[&header]);
}

// 届いていたフレームを処理し終えたら呼ばれる（タイマー割り込みからは 1ms ごと）。
// まだ返していない ack を返して、ack が来ないデータを送り直し、アプリが閉じて送り終えた接続を空きにする（割り込みを止めた状態で呼ぶ）
pub fn flush() {
    let now = crate::timer::ticks();
    for (id, c) in conns().iter_mut().enumerate() {
        let before = c.state;
        if c.unacked > 0 && c.state == State::Established {
            c.ack();
        }
        c.dial(now);
        c.resend(now);
        c.push();
        if c.state != before {
            super::socket::wake(id);
        }
        if c.finished() {
            c.release();
        }
    }
}

// 接続ごとの状態（割り込みを止めた状態で呼ぶ）
pub fn lights() -> [Light; LIGHTS] {
    let now = crate::timer::ticks();
    core::array::from_fn(|at| {
        let lit = |c: &Conn| match c {
            c if !c.used => Light::Free,
            c if now.saturating_sub(c.moved_at) < LIT_MS => Light::Busy,
            _ => Light::Open,
        };
        conns().iter().skip(at).step_by(LIGHTS).map(lit).max().unwrap_or(Light::Free)
    })
}

// 使っている接続の (こちら側のポート, 相手, 相手のポート)（割り込みを止めた状態で呼ぶ）
pub fn ends(id: usize) -> Option<(u16, Ip, u16)> {
    let c = conn(id);
    c.used.then_some((c.local_port, c.remote, c.remote_port))
}

// 空いている接続を取って、相手を書き込む。取れなければ None（割り込みを止めた状態で呼ぶ）
fn take(ip: Ip, port: u16) -> Option<usize> {
    let iss = super::random();
    // 空きがなければ、アプリが閉じて残りを送っている接続を切る
    let id = conns().iter().position(|c| !c.used).or_else(|| conns().iter().position(|c| c.left))?;
    if conn(id).left {
        conn(id).cut();
    }
    let (buf, size) = alloc_buffer(&BUFFER_PAGES)?;
    let Some((out, out_size)) = alloc_buffer(&SEND_PAGES) else {
        free_buffer(buf, size);
        return None;
    };
    // こちら側のポートは順に使う。閉じたばかりの接続と同じ番号にすると、相手が古い接続と取り違える
    let next = unsafe { &mut *(&raw mut NEXT_PORT) };
    if *next == 0 {
        *next = (iss % PORTS as u32) as u16 + 1;
    }
    let local_port = loop {
        let port = 49152 + *next % PORTS;
        *next = *next % PORTS + 1;
        if !conns().iter().any(|c| c.used && c.local_port == port) {
            break port;
        }
    };
    let c = conn(id);
    c.shut();
    *c = Conn {
        used: true,
        state: State::SynSent,
        remote: ip,
        remote_port: port,
        local_port,
        progress_at: crate::timer::ticks(),
        mss: MSS,
        snd_una: iss,
        snd_nxt: iss.wrapping_add(1), // SYN も1つ分の番号を使う
        snd_max: iss.wrapping_add(1),
        snd_end: iss.wrapping_add(1),
        cwnd: FIRST_CWND,
        ssthresh: usize::MAX,
        recover: iss.wrapping_add(1),
        out,
        out_size,
        start: iss.wrapping_add(1),
        buf,
        size,
        ..Conn::CLOSED
    };
    Some(id)
}

// つなぎ始めて、接続の番号を返す（待たない）。続きは flush が進める
pub fn start(ip: Ip, port: u16) -> Option<usize> {
    super::critical(|| {
        let id = take(ip, port)?;
        conn(id).dial(crate::timer::ticks());
        Some(id)
    })
}

// つながったか。まだなら None、つながらなかったか切れたら Some(false)
pub fn connected(id: usize) -> Option<bool> {
    with(id, |c| match c.state {
        State::SynSent => None,
        State::Established => Some(true),
        State::Closed => Some(false),
    })
}

// 送信バッファに入れて送る。入りきらない分は、wait なら空くまで待つ。入れた量を返す。切れたら None
pub fn send(id: usize, data: &[u8], wait: bool) -> Option<usize> {
    let mut sent = 0;
    while sent < data.len() {
        match with(id, |c| c.queue(&data[sent..]))? {
            0 if !wait => break,
            0 => {
                if !super::wait(super::socket::TIMEOUT, || conn(id).writable()) {
                    return None;
                }
            }
            n => sent += n,
        }
    }
    Some(sent)
}

// 受け取ったデータを buf に移す。まだ何もなければ timeout_ms まで待つ（0 なら待たない）
pub fn recv(id: usize, buf: &mut [u8], timeout_ms: u64) -> Recv {
    if timeout_ms == 0 {
        super::poll_now();
    } else {
        super::wait(timeout_ms, || conn(id).readable());
    }
    // 溜まっている分を先に渡す。相手が送り終わった・切れたと伝えるのは、全部渡してから
    let ready = with(id, |c| match c.state {
        _ if c.len > 0 => Ok((c.buf, c.size, c.head, c.len)),
        _ if c.fin => Err(Recv::Finished),
        State::Closed => Err(Recv::Closed),
        _ => Err(Recv::Empty),
    });
    let (base, size, head, len) = match ready {
        Ok(ready) => ready,
        Err(result) => return result,
    };
    // head から len byte は割り込みが書き換えないので、割り込みを止めずに写す
    let n = len.min(buf.len());
    let first = n.min(size - head); // バッファの終わりまでの分。残りは先頭から
    unsafe {
        core::ptr::copy_nonoverlapping((base + head) as *const u8, buf.as_mut_ptr(), first);
        core::ptr::copy_nonoverlapping(base as *const u8, buf.as_mut_ptr().add(first), n - first);
    }
    with(id, |c| {
        c.head = (c.head + n) & (c.size - 1);
        c.len -= n;
        c.window_opened();
    });
    Recv::Data(n)
}

// 残りを送らずに切る（アプリが閉じずに終わったとき）
pub fn abort(id: usize) {
    with(id, |c| c.cut())
}

// 閉じる。待たずに戻り、送信バッファの残りと FIN は後ろで送る（flush が空きにする）
pub fn close(id: usize) {
    with(id, |c| {
        c.start_waiting();
        (c.closing, c.left) = (true, true);
        c.push();
    })
}
