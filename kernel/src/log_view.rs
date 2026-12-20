// カーネルのログビューア（F12）。ホーム画面と同じように、ホームのタスクが画面に描く
//   Tab / ← → : イベントとシステムコールの切り替え
//   ↑ ↓       : 1行ずつさかのぼる（Shift で10行）。いちばん下にいる間は、新しい行に追いかける
//   Esc / F12 : 閉じる
use crate::{font, graphics::{self, color}, launcher, log, process, syscall, system_ui, timer};
use crate::keyboard::Key;

const TOP: usize = 0;
const HEADER: usize = 32;
const ROW: usize = 20;
const MARGIN: usize = 10;
const REDRAW_MS: u64 = 200;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Events,
    Calls,
}

static mut OPEN: bool = false;
static mut REQUESTED: bool = false;
static mut BACK: usize = 0; // 開く前に前にいたタスク
static mut TAB: Tab = Tab::Events;
static mut SCROLL: usize = 0; // いちばん新しい行から何行さかのぼっているか
static mut SEEN: (usize, usize) = (0, 0); // 最後に描いたときの log::written と log::call_epoch
static mut DRAWN_AT: u64 = 0;

// F12 が押された。割り込みから呼ぶので、描くのはホームのタスク（take_request）
pub fn request() {
    unsafe { REQUESTED = true };
}

pub fn take_request() -> bool {
    unsafe { core::mem::replace(&mut *(&raw mut REQUESTED), false) }
}

pub fn is_open() -> bool {
    unsafe { OPEN }
}

pub fn open(back: usize) {
    unsafe {
        OPEN = true;
        BACK = back;
        SCROLL = 0;
    }
}

// 閉じて、戻り先のタスクを返す
pub fn close() -> usize {
    unsafe { OPEN = false };
    unsafe { BACK }
}

// 別のタスクが前に出た
pub fn forget() {
    unsafe { OPEN = false };
}

pub fn key(key: Key, shift: bool) {
    let step = if shift { 10 } else { 1 };
    unsafe {
        match key {
            Key::Escape | Key::F12 => return process::close_log(),
            Key::Tab | Key::Left | Key::ShiftLeft | Key::Right | Key::ShiftRight => {
                TAB = if TAB == Tab::Events { Tab::Calls } else { Tab::Events };
                SCROLL = 0;
                return draw();
            }
            Key::Up => SCROLL += step,
            Key::Down => SCROLL = SCROLL.saturating_sub(step),
            _ => return,
        }
    }
    draw_rows();
}

// 新しいログが届いていたら描き直す
pub fn refresh() {
    if !is_open() || !process::at_home() {
        return;
    }
    let now = timer::ticks();
    let seen = (log::written(), log::call_epoch());
    if seen != unsafe { SEEN } && now - unsafe { DRAWN_AT } >= REDRAW_MS {
        draw_rows();
    }
}

// 描く行を詰めていく入れ物
pub(crate) struct CallText {
    buf: [u8; 256],
    len: usize,
}

impl CallText {
    fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    fn text(&mut self, text: &[u8]) -> &mut Self {
        let len = text.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + len].copy_from_slice(&text[..len]);
        self.len += len;
        self
    }

    fn number(&mut self, mut n: u64) -> &mut Self {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        self.text(&digits[at..])
    }

    // 小さい数は10進数、大きい数（番地など）は16進数
    fn value(&mut self, n: u64) -> &mut Self {
        if n < 65536 {
            return self.number(n);
        }
        self.text(b"0x");
        for shift in (0..16).rev().map(|i| i * 4).skip_while(|&shift| shift > 0 && n >> shift == 0) {
            self.text(&[b"0123456789ABCDEF"[(n >> shift & 0xF) as usize]]);
        }
        self
    }

    // 秒.ミリ秒
    fn time(&mut self, ms: u32) -> &mut Self {
        self.number(ms as u64 / 1000).text(b".");
        let milli = ms % 1000;
        self.text(&[b'0' + (milli / 100) as u8, b'0' + (milli / 10 % 10) as u8, b'0' + (milli % 10) as u8])
    }

    // 桁をそろえる（空白で width まで埋める）
    fn pad(&mut self, width: usize) -> &mut Self {
        while self.len < width && self.len < self.buf.len() {
            self.buf[self.len] = b' ';
            self.len += 1;
        }
        self
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

pub(crate) fn call_text(call: log::Call) -> CallText {
    let mut text = CallText::new();
    text.text(b"[").time(call.first).text(b"] ").text(launcher::name(call.app as usize)).pad(24);
    text.text(syscall::logged_name(call.number)).pad(48);
    if !call.noisy {
        text.value(call.args[0]).text(b" ").value(call.args[1]).text(b" ").value(call.args[2]);
        text.text(b" -> ").value(call.ret);
    }
    if call.count > 1 {
        text.text(b"  x").number(call.count as u64);
    }
    text
}

fn contains(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len()).any(|window| window == word)
}

fn event_color(line: &[u8]) -> u8 {
    if [&b"crash"[..], b"failed", b"denied", b"disk:", b"halted", b"error"].iter().any(|word| contains(line, word)) {
        color::LIGHT_RED
    } else {
        color::WHITE
    }
}

// 1行ぶんを塗り直してから描く（画面全体を塗り直すと、ちらつくので）
fn draw_row(row: usize, text: &[u8], color: u8) {
    let y = TOP + HEADER + row * ROW;
    graphics::rect(0, y, graphics::width(), ROW, color::BLACK);
    let (len, _) = font::fit(text, text.len(), graphics::width() - 2 * MARGIN, true);
    font::draw_small_text(MARGIN, y, &text[..len], color);
}

// 開いたとき・タブを切り替えたとき：画面全体を描く
pub fn draw() {
    let tab = unsafe { TAB };
    system_ui::draw_status_bar();
    graphics::rect(0, TOP, graphics::width(), system_ui::bar_top() - TOP, color::BLACK);
    let mut x = MARGIN;
    for (label, this) in [(&b"Events"[..], Tab::Events), (b"Syscalls", Tab::Calls)] {
        let c = if tab == this { color::YELLOW } else { color::GRAY };
        font::draw_text(x, TOP + 2, label, c);
        x += font::text_width(label) + 24;
    }
    draw_rows();
}

// ログの行だけを描き直す
fn draw_rows() {
    let rows = system_ui::bar_top().saturating_sub(TOP + HEADER) / ROW;
    let seen = (log::written(), log::call_epoch());
    let total = match unsafe { TAB } {
        Tab::Events => {
            let mut count = 0;
            log::each_line(256, |_| count += 1);
            count
        }
        Tab::Calls => log::call_count(),
    };
    let scroll = unsafe { SCROLL }.min(total.saturating_sub(rows));
    unsafe { SCROLL = scroll };
    let end = total - scroll;
    let start = end.saturating_sub(rows);

    match unsafe { TAB } {
        Tab::Events => {
            let mut index = 0;
            log::each_line(256, |line| {
                if index >= start && index < end {
                    draw_row(index - start, line, event_color(line));
                }
                index += 1;
            });
        }
        Tab::Calls => {
            for index in start..end {
                let Some(call) = log::call_at(index) else { break };
                let text = call_text(call);
                let c = if call.error { color::LIGHT_RED } else { color::WHITE };
                draw_row(index - start, text.as_bytes(), c);
            }
        }
    }
    for row in end - start..rows {
        graphics::rect(0, TOP + HEADER + row * ROW, graphics::width(), ROW, color::BLACK); // 行がなくなったところ
    }
    unsafe {
        SEEN = seen;
        DRAWN_AT = timer::ticks();
    }
}
