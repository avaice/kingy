// mDNS（RFC 6762）: LAN のサービス（プリンターなど）を探す
//   ntp.rs と同じく、聞くのも返事を受け取るのもタイマー割り込みの中で進む。一度に探すのは1つだけ
//   5353 以外のポートから聞くと、返事は聞いた相手だけに届く（6.7）。届いたメッセージの中身は、アプリが読む
use super::{Ip, Mac, udp};
use crate::timer;

const GROUP: Ip = [224, 0, 0, 251];
const GROUP_MAC: Mac = [0x01, 0x00, 0x5E, 0x00, 0x00, 0xFB];
const GROUP_PORT: u16 = 5353;
const FIRST_PORT: u16 = 1024; // こちら側のポートは、ここから上の中から毎回選ぶ
const HEADER_SIZE: usize = 12;
const QUESTION: usize = 5; // 質問の、名前の終わりの 0 と、種類とクラス
const TYPE_PTR: u16 = 12;
const CLASS_IN: u16 = 1;
const RESPONSE: u8 = 0x80;
const MAX_NAME: usize = 253;

const TRIES: u8 = 2;       // 聞く回数
const AGAIN: u64 = 1000;   // 聞き直すまでの時間（ms）
const LISTEN: u64 = 3000;  // 返事を集める時間（ms）
const KEEP: u64 = 1000;    // 集めた返事を、聞いた側が取りに来るまで覚えておく時間（ms）
const SPACE: usize = 16 << 10;
const RECORD: usize = 6; // 返事の前に付ける、送り主の IP アドレスと長さ

struct Search {
    name: [u8; MAX_NAME],
    len: usize,
    started: u64,
    tries: u8,
    port: u16,
    id: u16,
}

static mut SEARCH: Option<Search> = None;
static mut FOUND: [u8; SPACE] = [0; SPACE]; // 返事を、[IP アドレス, 長さ（リトルエンディアン）, メッセージ] の並びで置く
static mut FOUND_LEN: usize = 0;

// 割り込みを止めた状態で使う
fn search() -> &'static mut Option<Search> {
    unsafe { &mut *(&raw mut SEARCH) }
}

fn found() -> &'static [u8] {
    unsafe { &(&*(&raw const FOUND))[..FOUND_LEN] }
}

impl Search {
    fn step(&mut self, now: u64) {
        if self.tries == TRIES || now < self.started + AGAIN * self.tries as u64 {
            return;
        }
        self.tries += 1;
        let mut buf = [0; HEADER_SIZE + MAX_NAME + 1 + QUESTION];
        super::put16(&mut buf[0..], self.id);
        super::put16(&mut buf[4..], 1); // 質問は1つ
        let mut i = HEADER_SIZE;
        for label in self.name[..self.len].split(|&c| c == b'.') {
            buf[i] = label.len() as u8;
            buf[i + 1..i + 1 + label.len()].copy_from_slice(label);
            i += 1 + label.len();
        }
        super::put16(&mut buf[i + 1..], TYPE_PTR);
        super::put16(&mut buf[i + 3..], CLASS_IN);
        udp::send_to(GROUP_MAC, self.port, GROUP, GROUP_PORT, &buf[..i + QUESTION]);
    }
}

// name（_ipp._tcp.local など）のサービスを探して届いた返事を、buf に写す。探している途中なら None（待たない）
pub fn find(name: &[u8], buf: &mut [u8]) -> Option<Result<usize, ()>> {
    if name.len() > MAX_NAME || name.split(|&c| c == b'.').any(|label| label.is_empty() || label.len() > 63) {
        return Some(Err(()));
    }
    super::critical(|| {
        let now = timer::ticks();
        if let Some(s) = search() {
            if now < s.started + LISTEN {
                return None;
            }
            if s.name[..s.len] == *name && now < s.started + LISTEN + KEEP {
                let found = found();
                return Some(buf.get_mut(..found.len()).ok_or(()).map(|buf| {
                    buf.copy_from_slice(found);
                    found.len()
                }));
            }
        }
        unsafe { FOUND_LEN = 0 };
        let random = super::random();
        let port = FIRST_PORT + ((random >> 16) % (0x10000 - FIRST_PORT as u32)) as u16;
        let s = search().insert(Search { name: [0; MAX_NAME], len: name.len(), started: now, tries: 0, port, id: random as u16 });
        s.name[..name.len()].copy_from_slice(name);
        s.step(now);
        None
    })
}

// 別のネットワークに移ったら、前のネットワークで見つけたものを忘れる（割り込みを止めた状態で呼ぶ）
pub fn forget() {
    *search() = None;
}

// 1ms ごとに呼ばれる（割り込みを止めた状態で呼ぶ）
pub fn flush() {
    if let Some(s) = search() {
        s.step(timer::ticks());
    }
}

// 届いた UDP のデータが、探しているものへの返事なら覚える（割り込みを止めた状態で呼ぶ）
pub fn receive(src: Ip, src_port: u16, port: u16, msg: &[u8]) {
    let Some(s) = search() else {
        return;
    };
    if src_port != GROUP_PORT || port != s.port || timer::ticks() >= s.started + LISTEN {
        return;
    }
    if msg.len() < HEADER_SIZE || super::get16(msg) != s.id || msg[2] & RESPONSE == 0 {
        return;
    }
    // 聞き直した分への、同じ返事は捨てる
    let mut at = 0;
    while let Some(record) = found().get(at..).filter(|rest| !rest.is_empty()) {
        let end = RECORD + u16::from_le_bytes([record[4], record[5]]) as usize;
        if record[..4] == src && record[RECORD..end] == *msg {
            return;
        }
        at += end;
    }
    let Some(space) = (unsafe { &mut *(&raw mut FOUND) }).get_mut(at..at + RECORD + msg.len()) else {
        return;
    };
    space[..4].copy_from_slice(&src);
    space[4..6].copy_from_slice(&(msg.len() as u16).to_le_bytes());
    space[RECORD..].copy_from_slice(msg);
    unsafe { FOUND_LEN = at + space.len() };
}
