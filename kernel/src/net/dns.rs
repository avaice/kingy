// DNS: 名前（example.com）からIPアドレスを、DNSサーバーに聞く
//   聞いている途中の名前と返事を、全部のアプリで1つの表（ENTRIES）に置く。返事は、期限（TTL）まで覚えておく
//   聞くのも返事を受け取るのもタイマー割り込みの中で進むので、待つ側は ask を繰り返し呼ぶだけでいい
use super::{Ip, ipv4, udp};
use crate::timer;

const SERVER_PORT: u16 = 53;
const FIRST_PORT: u16 = 1024; // こちら側のポートは、ここから上の中から毎回選ぶ
const HEADER_SIZE: usize = 12;
const QUESTION: usize = 5;    // 質問の、名前の終わりの 0 と、種類とクラス
const TYPE_A: u16 = 1; // IPv4アドレス
const CLASS_IN: u16 = 1;
const NO_ERROR: u8 = 0; // 返事の結果
const NO_NAME: u8 = 3;  // その名前はない

const MAX: usize = 32;       // 覚えておく名前の数
const MAX_NAME: usize = 253;
const TRIES: u8 = 3;         // 聞く回数
const TIMEOUT: u64 = 1000;   // 返事を待つ時間（ms）。聞き直すたびに、この分だけ延ばす
const GIVE_UP: u64 = 10_000; // DNSサーバーのMACアドレスが分からないときも含めて、待つ時間の上限（ms）
const MIN_KEEP: u64 = 1000;  // TTL が 0 や一時的な失敗でも、聞いた側が取りに来るまでは覚えておく（ms）
const MAX_KEEP: u64 = 3_600_000; // TTL が長くても、これ以上は覚えておかない（ms）
const KEEP_MISSING: u64 = 3000;  // 名前かIPアドレスがないという返事を覚えておく時間（ms）

#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    Waiting, // 聞いている途中
    Found(Ip),
    Failed,
}

#[derive(Clone, Copy)]
struct Entry {
    name: [u8; MAX_NAME],
    len: usize, // 0 = 空き
    done: bool,
    ip: Option<Ip>, // done のときの答え（None なら失敗）
    until: u64,     // 覚えておく期限（聞いている間は、諦める時刻）
    id: u16,
    port: u16,
    tries: u8,
    next: u64,       // 次に聞き直す時刻
    asked_mac: u64,  // DNSサーバーのMACアドレスを、最後に聞いた時刻
}

impl Entry {
    const FREE: Entry = Entry { name: [0; MAX_NAME], len: 0, done: false, ip: None, until: 0, id: 0, port: 0, tries: 0, next: 0, asked_mac: 0 };

    fn finish(&mut self, ip: Option<Ip>, keep: u64) {
        (self.done, self.ip, self.until) = (true, ip, timer::ticks() + keep);
        crate::process::wake_all();
    }

    // 聞く（返事が来なければ、聞き直す）
    fn step(&mut self, now: u64) {
        if self.len == 0 || self.done || (self.tries > 0 && now < self.next) {
            return;
        }
        if self.tries == TRIES || now >= self.until {
            return self.finish(None, MIN_KEEP);
        }
        let server = super::config().dns;
        let Some(mac) = ipv4::find_route(server, &mut self.asked_mac) else {
            return;
        };
        let mut buf = [0; HEADER_SIZE + MAX_NAME + 1 + QUESTION];
        udp::send_to(mac, self.port, server, SERVER_PORT, self.query(&mut buf));
        self.tries += 1;
        self.next = now + TIMEOUT * self.tries as u64;
    }

    fn query<'a>(&self, buf: &'a mut [u8]) -> &'a [u8] {
        super::put16(&mut buf[0..], self.id);
        super::put16(&mut buf[2..], 0x0100); // 再帰的に調べて
        super::put16(&mut buf[4..], 1);      // 質問は1つ
        // example.com → 7 example 3 com 0
        let mut i = HEADER_SIZE;
        for label in self.name[..self.len].split(|&c| c == b'.') {
            buf[i] = label.len() as u8;
            buf[i + 1..i + 1 + label.len()].copy_from_slice(label);
            i += 1 + label.len();
        }
        buf[i] = 0;
        super::put16(&mut buf[i + 1..], TYPE_A);
        super::put16(&mut buf[i + 3..], CLASS_IN);
        &buf[..i + QUESTION]
    }
}

static mut ENTRIES: [Entry; MAX] = [Entry::FREE; MAX];

// 割り込みを止めた状態で使う
fn entries() -> &'static mut [Entry; MAX] {
    unsafe { &mut *(&raw mut ENTRIES) }
}

// name の答え。覚えていなければ聞き始める（待たない）
pub fn ask(name: &[u8]) -> Answer {
    if name.len() > MAX_NAME || name.split(|&c| c == b'.').any(|label| label.is_empty() || label.len() > 63) {
        return Answer::Failed;
    }
    super::critical(|| {
        if super::config().dns == [0; 4] {
            return Answer::Failed; // 聞く相手がいない。失敗を覚えると、次のネットワークでも失敗する
        }
        let now = timer::ticks();
        let known = entries().iter().position(|e| e.name[..e.len].eq_ignore_ascii_case(name));
        if let Some(e) = known.map(|at| &entries()[at]).filter(|e| !e.done || now < e.until) {
            return match (e.done, e.ip) {
                (false, _) => Answer::Waiting,
                (true, Some(ip)) => Answer::Found(ip),
                (true, None) => Answer::Failed,
            };
        }
        // 空きがなければ、期限が一番早いものを忘れる。全部が聞いている途中なら、空くまで待たせる
        let oldest = || (0..MAX).filter(|&i| entries()[i].len == 0 || entries()[i].done).min_by_key(|&i| entries()[i].until);
        let Some(at) = known.or_else(oldest) else {
            return Answer::Waiting;
        };
        // 問い合わせ番号とポートは毎回変える
        let random = super::random();
        let e = &mut entries()[at];
        *e = Entry {
            len: name.len(),
            until: now + GIVE_UP,
            id: random as u16,
            port: FIRST_PORT + ((random >> 16) % (0x10000 - FIRST_PORT as u32)) as u16,
            ..Entry::FREE
        };
        e.name[..name.len()].copy_from_slice(name);
        e.step(now);
        Answer::Waiting
    })
}

// 別のネットワークに移ったら、全部忘れる（割り込みを止めた状態で呼ぶ）
pub fn forget() {
    entries().fill(Entry::FREE);
}

// ip につながらなかった。次は聞き直して、別のIPアドレスを試せるようにする（割り込みを止めた状態で呼ぶ）
pub fn forget_ip(ip: Ip) {
    for e in entries().iter_mut().filter(|e| e.done && e.ip == Some(ip)) {
        *e = Entry::FREE;
    }
}

// 1ms ごとに呼ばれる（割り込みを止めた状態で呼ぶ）
pub fn flush() {
    let now = timer::ticks();
    for e in entries() {
        e.step(now);
    }
}

// 届いた UDP のデータが、聞いている途中の質問への返事なら受け取る（割り込みを止めた状態で呼ぶ）
pub fn receive(src: Ip, src_port: u16, port: u16, msg: &[u8]) {
    if src != super::config().dns || src_port != SERVER_PORT {
        return;
    }
    for e in entries().iter_mut().filter(|e| e.len > 0 && !e.done && e.tries > 0 && e.port == port) {
        let mut buf = [0; HEADER_SIZE + MAX_NAME + 1 + QUESTION];
        let query = e.query(&mut buf);
        if answers(msg, query) {
            match parse(msg, query.len()) {
                Some((ip, ttl)) => e.finish(Some(ip), (ttl as u64 * 1000).clamp(MIN_KEEP, MAX_KEEP)),
                None => e.finish(None, if matches!(msg[3] & 0xF, NO_ERROR | NO_NAME) { KEEP_MISSING } else { MIN_KEEP }),
            }
            return;
        }
    }
}

// query への返事か。番号と、書き写された質問（大文字と小文字は区別しない）が同じものだけ
fn answers(msg: &[u8], query: &[u8]) -> bool {
    const RESPONSE: u16 = 0xF800; // 返事の印と、問い合わせの種類
    msg.len() >= query.len()
        && msg[..2] == query[..2]
        && super::get16(&msg[2..]) & RESPONSE == 0x8000
        && super::get16(&msg[4..]) == 1
        && msg[HEADER_SIZE..query.len()].eq_ignore_ascii_case(&query[HEADER_SIZE..])
}

// 返事の中のIPアドレスと、覚えておいてよい秒数。i は質問の次の位置
fn parse(msg: &[u8], mut i: usize) -> Option<(Ip, u32)> {
    let answers = super::get16(&msg[6..]);
    let mut keep = u32::MAX;
    for _ in 0..answers {
        i = skip_name(msg, i)?;
        let record = msg.get(i..i + 10)?;
        let len = super::get16(&record[8..]) as usize;
        let data = msg.get(i + 10..i + 10 + len)?;
        let ttl = super::get32(&record[4..]);
        keep = keep.min(if ttl >> 31 != 0 { 0 } else { ttl }); // 一番上のビットが立っていたら 0 とみなす決まり
        if super::get16(record) == TYPE_A && super::get16(&record[2..]) == CLASS_IN && len == 4 {
            return Some((data.try_into().unwrap(), keep));
        }
        i += 10 + len; // CNAME などは飛ばす
    }
    None
}

// 名前を飛ばして、その次の位置を返す
fn skip_name(msg: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *msg.get(i)? as usize;
        if len == 0 {
            return Some(i + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Some(i + 2); // 前に出てきた名前を指している（圧縮）
        }
        i += 1 + len;
    }
}
