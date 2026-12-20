// TCP: 順番どおり・取りこぼしなく届ける。接続は全部のアプリを合わせて MAX 本まで
//   送ったデータには番号（seq）を振り、相手は「ここまで受け取った」（ack）を返す。返ってこなければ送り直す
//   届いたデータは接続ごとの受信バッファに溜めて、アプリが取りに来たら渡す
//   送るデータは送信バッファに写してすぐ送り、アプリには待たずに戻る。ack が来なければタイマー割り込みで送り直す
//   フレームはタイマー割り込みの中で届くので、接続（Conn）は割り込みを止めている間だけ触る
use super::{Ip, Mac, ipv4, timer_seed};
use crate::memory;

const FIN: u8 = 0x01; // もう送るものはない
const SYN: u8 = 0x02; // つなぎたい
const RST: u8 = 0x04; // 強制終了
const PSH: u8 = 0x08; // すぐ渡して
const ACK: u8 = 0x10; // ack の欄が有効
const HEADER_SIZE: usize = 20;
const MAX_HEADER: usize = 60; // オプションを付けたときの最大
const MSS: usize = 1460; // 1回に送る最大の量（1500 - IPのヘッダ - TCPのヘッダ）
const BUFFER_PAGES: [usize; 3] = [256, 64, 16]; // 受信バッファの大きさ（1MB。借りられなければ小さくする）。2の累乗にする
const SEND_PAGES: [usize; 2] = [4, 1]; // 送信バッファの大きさ（16KB）。2の累乗にする
const RTO: u64 = 1000;  // ack を待つ時間（ms）。過ぎたら送り直す
const RETRIES: u8 = 5;  // 送り直す回数の上限。超えたら切れたとみなす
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
    SynSent,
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
    mac: Mac,     // 次に渡す相手（同じLANの相手か、ルーター）
    mss: usize,   // 相手が1回に受け取れる最大の量
    snd_una: u32, // 相手が受け取ったと言ってくれた番号
    snd_nxt: u32, // 次に送る番号
    fin_sent: bool, // こちらの FIN を送った（snd_nxt の最後の1つは FIN）

    // 送信バッファ（輪っか）。番号が snd_una から snd_nxt までの、まだ ack が来ていないデータを置いておく
    // 番号 n のデータは、(n - start) を大きさで割った余りの位置にある
    out: usize,      // 番地（0 = 借りていない）
    out_size: usize, // 大きさ
    start: u32,      // 最初のデータの番号
    sent_at: u64,    // ack を待っている一番古いデータを送った時刻（ms）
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
        mac: [0; 6],
        mss: 0, // 全部 0 にして、カーネルのファイルに場所を取らないようにする（つなぐときに MSS にする）
        snd_una: 0,
        snd_nxt: 0,
        fin_sent: false,
        out: 0,
        out_size: 0,
        start: 0,
        sent_at: 0,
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
        self.used = false;
    }

    // 切って、バッファを返す
    fn shut(&mut self) {
        self.state = State::Closed;
        free_buffer(self.buf, self.size);
        free_buffer(self.out, self.out_size);
        (self.buf, self.size, self.head, self.len) = (0, 0, 0, 0);
        (self.out, self.out_size) = (0, 0);
    }

    // 送ったデータの終わりの次の番号（FIN の分は除く）
    fn data_end(&self) -> u32 {
        self.snd_nxt.wrapping_sub(self.fin_sent as u32)
    }

    // 送信バッファの空き
    fn room(&self) -> usize {
        self.out_size - self.data_end().wrapping_sub(self.snd_una) as usize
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
        if self.state != State::Established || self.fin_sent {
            return None;
        }
        let n = data.len().min(self.room());
        if n == 0 {
            return Some(0);
        }
        let at = self.snd_nxt.wrapping_sub(self.start) as usize & (self.out_size - 1);
        let first = n.min(self.out_size - at);
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), (self.out + at) as *mut u8, first);
            core::ptr::copy_nonoverlapping(data[first..].as_ptr(), self.out as *mut u8, n - first);
        }
        if self.snd_una == self.snd_nxt {
            (self.sent_at, self.retries) = (crate::timer::ticks(), 0); // ack を待ち始める
        }
        let mut segment = [0u8; MSS];
        let mut seq = self.snd_nxt;
        self.snd_nxt = seq.wrapping_add(n as u32);
        while seq != self.snd_nxt {
            let len = (self.snd_nxt.wrapping_sub(seq) as usize).min(self.mss);
            self.copy_out(seq, len, &mut segment);
            self.send_segment(ACK | PSH, seq, &segment[..len]); // 送れなくても、タイマーが送り直す
            seq = seq.wrapping_add(len as u32);
        }
        Some(n)
    }

    // ack を待ちすぎたデータを送り直す（一番古い1つ分）。送り直しすぎたら切れたとみなす
    fn resend(&mut self, now: u64) {
        let pending = self.data_end().wrapping_sub(self.snd_una) as usize;
        if self.state != State::Established || pending == 0 || now - self.sent_at < RTO {
            return;
        }
        if self.retries >= RETRIES {
            self.state = State::Closed;
            return;
        }
        let mut segment = [0u8; MSS];
        let len = pending.min(self.mss);
        self.copy_out(self.snd_una, len, &mut segment);
        self.send_segment(ACK | PSH, self.snd_una, &segment[..len]);
        (self.sent_at, self.retries) = (now, self.retries + 1);
    }

    // 送ったものを全部受け取ってもらえた（切れたときも true）
    fn acked_all(&self) -> bool {
        !after(self.snd_nxt, self.snd_una) || self.state != State::Established
    }

    // recv が待たずに返せる（データがある・送り終わった・切れた）
    fn readable(&self) -> bool {
        self.len > 0 || self.fin || self.state != State::Established
    }

    // 相手に伝える窓（あと何byte受け取れるか）。窓の欄に入る数に丸める
    fn window(&self) -> usize {
        ((self.size - self.len) >> self.shift).min(0xFFFF) << self.shift
    }

    fn send_segment(&mut self, flags: u8, seq: u32, data: &[u8]) -> bool {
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
        let sent = ipv4::send_to(self.mac, self.remote, ipv4::TCP, &[header, data]);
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
        if !self.send_segment(ACK, self.snd_nxt, &[]) {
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
                (3, [_]) => self.shift = WINDOW_SHIFT, // 相手も対応しているときだけ、窓を割って伝える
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
                } else if flags & SYN != 0 {
                    self.read_options(&packet[HEADER_SIZE..offset]);
                    self.rcv_nxt = seq.wrapping_add(1);
                    self.snd_una = ack;
                    self.state = State::Established;
                    self.ack();
                }
            }
            State::Established => self.receive_segment(seq, ack, flags, data),
            State::Closed => {}
        }
    }

    fn receive_segment(&mut self, seq: u32, ack: u32, flags: u8, mut data: &[u8]) {
        let free = self.size - self.len;
        let mut offset = seq.wrapping_sub(self.rcv_nxt) as i32 as isize; // 窓の先頭から数えた位置。負なら、もう受け取った所
        if flags & RST != 0 {
            if offset >= 0 && offset as usize <= free {
                self.state = State::Closed; // 窓の外を指す RST は、古いか偽物なので無視する
            }
            return;
        }
        if flags & ACK != 0 && after(ack, self.snd_una) && !after(ack, self.snd_nxt) {
            self.snd_una = ack;
            (self.sent_at, self.retries) = (crate::timer::ticks(), 0); // 残りの ack を待ち直す
        }
        let fin = flags & FIN != 0;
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
    match conns().iter_mut().find(|c| c.owns(src, packet)) {
        Some(c) => {
            c.moved_at = crate::timer::ticks();
            c.receive(packet);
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
    ipv4::reply(src, ipv4::TCP, &[&header]);
}

// 届いていたフレームを処理し終えたら呼ばれる（タイマー割り込みからは 1ms ごと）。
// まだ返していない ack を返して、ack が来ないデータを送り直す（割り込みを止めた状態で呼ぶ）
pub fn flush() {
    let now = crate::timer::ticks();
    for c in conns() {
        if c.unacked > 0 && c.state == State::Established {
            c.ack();
        }
        c.resend(now);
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

// 空いている接続を取って、相手を書き込む。取れなければ None（割り込みを止めた状態で呼ぶ）
fn take(ip: Ip, port: u16, mac: Mac, iss: u32) -> Option<usize> {
    let id = conns().iter().position(|c| !c.used)?;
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
        mac,
        mss: MSS,
        snd_una: iss,
        snd_nxt: iss.wrapping_add(1), // SYN も1つ分の番号を使う
        out,
        out_size,
        start: iss.wrapping_add(1),
        buf,
        size,
        ..Conn::CLOSED
    };
    Some(id)
}

// つないで、接続の番号を返す
pub fn connect(ip: Ip, port: u16) -> Option<usize> {
    // 次に渡す相手は先に調べておく（割り込みの中から ack を返すときは、ARP の返事を待てない）
    let mac = ipv4::route(ip)?;
    let iss = timer_seed();
    let id = super::critical(|| take(ip, port, mac, iss))?;
    for _ in 0..3 {
        with(id, |c| c.send_segment(SYN, iss, &[]));
        if super::wait(2000, || conn(id).state != State::SynSent) {
            break;
        }
    }
    with(id, |c| {
        if c.state == State::Established {
            return Some(id);
        }
        c.release();
        None
    })
}

// 送信バッファに入れて送る。入りきらない分は、空くまで待つ。切れたら false
pub fn send(id: usize, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        match with(id, |c| c.queue(data)) {
            None => return false,
            Some(0) => {
                if !super::wait(super::socket::TIMEOUT, || conn(id).room() > 0 || conn(id).state != State::Established) {
                    return false;
                }
            }
            Some(n) => data = &data[n..],
        }
    }
    true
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
        State::Established => Err(Recv::Empty),
        _ => Err(Recv::Closed),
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

// 待たずに切る（アプリが閉じずに終わったとき）
pub fn abort(id: usize) {
    with(id, |c| {
        if c.state == State::Established {
            c.send_segment(RST | ACK, c.snd_nxt, &[]);
        }
        c.release();
    })
}

pub fn close(id: usize) {
    let sent = with(id, |c| {
        if c.state != State::Established {
            return false;
        }
        let seq = c.snd_nxt;
        c.snd_nxt = seq.wrapping_add(1);
        c.fin_sent = true;
        c.send_segment(FIN | ACK, seq, &[]);
        true
    });
    if sent {
        super::wait(RTO, || conn(id).acked_all());
    }
    with(id, |c| c.release());
}
