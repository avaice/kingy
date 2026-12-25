// NTP: 今の時刻を、NTP サーバーに聞く
//   dns.rs と同じく、聞くのも返事を受け取るのもタイマー割り込みの中で進む。一度に聞くのは1つだけ
use super::{Ip, ipv4, udp};
use crate::timer;

const SERVER_PORT: u16 = 123;
const FIRST_PORT: u16 = 1024; // こちら側のポートは、ここから上の中から毎回選ぶ
const SIZE: usize = 48;
const CLIENT: u8 = 4 << 3 | 3; // バージョン 4 の、クライアントからの問い合わせ
const SERVER: u8 = 4;          // サーバーからの返事
const UNSYNCHRONIZED: u8 = 3;  // サーバーの時計が合っていない
const UNIX_EPOCH: u64 = 2_208_988_800; // 1900年1月1日から1970年1月1日までの秒数

const TRIES: u8 = 3;         // 聞く回数
const TIMEOUT: u64 = 1000;   // 返事を待つ時間（ms）。聞き直すたびに、この分だけ延ばす
const GIVE_UP: u64 = 10_000; // MACアドレスが分からないときも含めて、待つ時間の上限（ms）
const KEEP: u64 = 1000;      // 答えを、聞いた側が取りに来るまで覚えておく時間（ms）

#[derive(Clone, Copy)]
enum State {
    Waiting,
    Found { time: u64, at: u64 }, // at（ticks）のときの時刻（ms）
    Failed,
}

struct Query {
    server: Ip,
    state: State,
    until: u64, // 答えを覚えておく期限（聞いている間は、諦める時刻）
    port: u16,
    id: [u8; 8], // 返事に書き写される印
    tries: u8,
    sent: u64,
    asked_mac: u64,
}

static mut QUERY: Option<Query> = None;

// 割り込みを止めた状態で使う
fn query() -> &'static mut Option<Query> {
    unsafe { &mut *(&raw mut QUERY) }
}

impl Query {
    fn finish(&mut self, state: State) {
        (self.state, self.until) = (state, timer::ticks() + KEEP);
        crate::process::wake_all();
    }

    // 聞く（返事が来なければ、聞き直す）
    fn step(&mut self, now: u64) {
        if !matches!(self.state, State::Waiting) || (self.tries > 0 && now < self.sent + TIMEOUT * self.tries as u64) {
            return;
        }
        if self.tries == TRIES || now >= self.until {
            return self.finish(State::Failed);
        }
        let Some(mac) = ipv4::find_route(self.server, &mut self.asked_mac) else {
            return;
        };
        // 前に聞いた分への遅い返事を、今回の返事と間違えないように、印は毎回変える
        super::put32(&mut self.id, super::random());
        super::put32(&mut self.id[4..], super::random());
        let mut msg = [0; SIZE];
        msg[0] = CLIENT;
        msg[40..48].copy_from_slice(&self.id);
        udp::send_to(mac, self.port, self.server, SERVER_PORT, &msg);
        self.tries += 1;
        self.sent = now;
    }
}

// server に聞いた今の時刻（1970年からの ms）。聞いている途中なら None（待たない）
pub fn ask(server: Ip) -> Option<Result<u64, ()>> {
    super::critical(|| {
        let now = timer::ticks();
        if let Some(q) = query() {
            let current = q.server == server && now < q.until;
            match q.state {
                State::Waiting => return None,
                State::Found { time, at } if current => return Some(Ok(time + (now - at))),
                State::Failed if current => return Some(Err(())),
                _ => {}
            }
        }
        let port = FIRST_PORT + (super::random() % (0x10000 - FIRST_PORT as u32)) as u16;
        query()
            .insert(Query { server, state: State::Waiting, until: now + GIVE_UP, port, id: [0; 8], tries: 0, sent: 0, asked_mac: 0 })
            .step(now);
        None
    })
}

// 1ms ごとに呼ばれる（割り込みを止めた状態で呼ぶ）
pub fn flush() {
    if let Some(q) = query() {
        q.step(timer::ticks());
    }
}

// 届いた UDP のデータが、聞いている途中の問い合わせへの返事なら受け取る（割り込みを止めた状態で呼ぶ）
pub fn receive(src: Ip, src_port: u16, port: u16, msg: &[u8]) {
    let Some(q) = query() else {
        return;
    };
    if !matches!(q.state, State::Waiting) || q.tries == 0 || src != q.server || src_port != SERVER_PORT || port != q.port {
        return;
    }
    if msg.len() < SIZE || msg[0] & 7 != SERVER || msg[24..32] != q.id {
        return;
    }
    let now = timer::ticks();
    q.finish(match parse(msg) {
        // 返事が戻ってくるのにかかった時間は、往復の半分とみなす
        Some(time) => State::Found { time: time + (now - q.sent) / 2, at: now },
        None => State::Failed,
    });
}

// サーバーが返事を送った時刻（1970年からの ms）
fn parse(msg: &[u8]) -> Option<u64> {
    let stratum = msg[1]; // 0 は断られた、16 以上は合っていない
    if msg[0] >> 6 == UNSYNCHRONIZED || !(1..16).contains(&stratum) {
        return None;
    }
    let (seconds, fraction) = (super::get32(&msg[40..]) as u64, super::get32(&msg[44..]) as u64);
    // 秒は 32bit なので 2036年に 0 へ戻る。一番上のビットが 0 なら、戻った後とみなす
    let seconds = if seconds >> 31 == 0 { seconds + (1 << 32) } else { seconds };
    Some(seconds.checked_sub(UNIX_EPOCH)? * 1000 + (fraction * 1000 >> 32))
}
