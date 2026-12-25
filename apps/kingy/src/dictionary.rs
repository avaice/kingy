// かな漢字変換の辞書を引く。辞書と言語モデルのファイルはカーネルが一度だけ読んで、読み取り専用で写す（DICTIONARY）。
// 文の変換の辞書と言語モデルは大きいので、カーネルが起動のあと少しずつ読む。読み終わるまで、先読み（idle）は何もしない
// system/dict.txt は 1行が「よみ<TAB>候補/候補/…」で、よみのバイト列の順に並んでいる。
// ユーザー辞書（system/config/userdict.txt）は、1行が「よみ 語」。こちらの語を先に出す
use crate::ime::protocol::{AHEAD, ALTERNATIVE, MAX_READING, RESIZE};
use crate::lm::{Arena, MAX_LENGTH, Model};
use crate::rerank::Rerank;
use crate::{DICTIONARY, USER_DICTIONARY, ok, reserve, revision, sentence, syscall, ticks, ticks_per_second};

const USER_MAX: usize = 8192; // ユーザー辞書は 8KB まで
const CONTEXT: usize = 4 * MAX_LENGTH; // 読みの手前の文字を覚えておくバイト数
const AFTER: usize = 64; // 語のあとに続く文字を覚えておくバイト数
const RANK: u64 = 0xffff << 32; // ALTERNATIVE の rank
const SLICE: u64 = 250; // キーを待つ間に先読みを進める時間（1/250 秒）

static mut MAPPED: [Option<&'static [u8]>; 3] = [None; 3];
static mut USER: [u8; USER_MAX] = [0; USER_MAX];
static mut USER_CHANGED: bool = false;
static mut USER_LEN: usize = 0;
static mut USER_REVISION: Option<u64> = None; // 読んだときの REVISION
static mut SCRATCH: usize = 0; // 文の変換の作業場所（借りるまでは 0）
static mut RERANK: usize = 0; // 言語モデルで並べ直す場所（借りるまでは 0、使えなければ usize::MAX）
// 先頭は、今の変換か、次にいちばん変換しそうな読み。残りは、その次に変換しそうな読み
static mut NEXT: [Ahead; AHEAD] = [const { Ahead { context: [0; CONTEXT], context_len: 0, reading: [0; MAX_READING], reading_len: 0, after: [0; AFTER], after_len: 0, request: 0, waiting: false } }; AHEAD];
static mut SLICE_TICKS: u64 = 0; // SLICE を ticks の単位にしたもの

// これから変換しそうな読み。キーを待つ間に、言語モデルの計算を進めておく
struct Ahead {
    context: [u8; CONTEXT], // 読みの手前の文字（入力欄の先頭からなら、改行で始める）
    context_len: usize,
    reading: [u8; MAX_READING],
    reading_len: usize,
    after: [u8; AFTER], // 語の候補のあとに続く文字
    after_len: usize,
    request: u64,
    waiting: bool, // 計算が残っている
}

impl Ahead {
    fn set(&mut self, context: &[u8], reading: &[u8], after: &[u8], request: u64) {
        let mut start = context.len();
        let mut count = 0;
        while start > 0 && count < MAX_LENGTH - 1 && context.len() - start < CONTEXT - 1 {
            start -= 1;
            count += usize::from(context[start] & 0xC0 != 0x80);
        }
        // 空行だけが続くときも、文頭を表す改行は一つだけ渡す。
        let context = if context[start..].trim_ascii().is_empty() {
            start = 0;
            &[][..]
        } else {
            context
        };
        let first = usize::from(start == 0);
        self.context[0] = b'\n';
        self.context_len = first + context.len() - start;
        self.context[first..self.context_len].copy_from_slice(&context[start..]);
        self.reading_len = reading.len().min(MAX_READING);
        self.reading[..self.reading_len].copy_from_slice(&reading[..self.reading_len]);
        self.after_len = after.len().min(AFTER);
        while self.after_len > 0 && after.get(self.after_len).is_some_and(|byte| byte & 0xC0 == 0x80) {
            self.after_len -= 1;
        }
        self.after[..self.after_len].copy_from_slice(&after[..self.after_len]);
        self.request = request;
    }

    // 上位の候補を、言語モデルで並べ直す計算を進める。request の順位まで決め終えたら true。
    // spare なら、ほかの計算の結果を捨てない範囲で進める
    fn work(
        &self, rerank: &mut Rerank, dictionary: &sentence::Dictionary<'_>, scratch: &mut sentence::Scratch, spare: bool, more: &mut dyn FnMut() -> bool,
    ) -> bool {
        // 語の候補は、同じ並びから rank 番目を取り出す
        let alternative = self.request & (u64::MAX << 48) == ALTERNATIVE;
        let request = if alternative { self.request & !RANK } else { self.request };
        let words = user();
        // lookup などが先に辞書を読み直した場合も、古い候補を使わない。
        if unsafe { core::mem::replace(&mut *(&raw mut USER_CHANGED), false) } {
            rerank.invalidate_words();
        }
        rerank.aim(&self.context[..self.context_len], &self.reading[..self.reading_len], &self.after[..self.after_len], request);
        rerank.work(dictionary, words, scratch, self.rank() + 1, spare, more)
    }

    fn rank(&self) -> usize {
        if self.request & (u64::MAX << 48) == ALTERNATIVE { ((self.request & RANK) >> 32) as usize } else { 0 }
    }
}

// kind 0 は語の辞書、1 は文の変換の辞書、2 は言語モデル。なければ空。
// wait でなければ、カーネルが読んでいる途中のときは、待たずに None を返す
fn map(kind: u64, wait: bool) -> Option<&'static [u8]> {
    let slot = unsafe { &mut (*(&raw mut MAPPED))[kind as usize] };
    if slot.is_none() {
        let mut size = 0u64;
        let addr = syscall(DICTIONARY, [kind, (&raw mut size) as u64, !wait as u64, 0, 0, 0]);
        if addr == 0 {
            return None;
        }
        *slot = Some(ok(addr).map_or(&[][..], |addr| unsafe { core::slice::from_raw_parts(addr as *const u8, size as usize) }));
    }
    *slot
}

fn mapped(kind: u64) -> &'static [u8] {
    map(kind, true).unwrap_or_default()
}

// 設定が変わったら（ユーザー辞書を書き換えたかもしれない）、読み直す
fn user() -> &'static [u8] {
    let now = revision();
    unsafe {
        if USER_REVISION != Some(now) {
            USER_REVISION = Some(now);
            USER_CHANGED = true;
            let buf = &mut *(&raw mut USER);
            USER_LEN = ok(syscall(USER_DICTIONARY, [buf.as_mut_ptr() as u64, USER_MAX as u64, 0, 0, 0, 0])).map_or(0, |len| len as usize);
        }
        &(&*(&raw const USER))[..USER_LEN]
    }
}

// reading の index 番目の候補。辞書がなかったり、候補がなかったりしたら None
pub fn lookup(reading: &[u8], index: usize) -> Option<&'static [u8]> {
    let mut index = index;
    for line in user().split(|&c| c == b'\n') {
        let word = line.strip_prefix(reading).and_then(|rest| rest.strip_prefix(b" ")).map(<[u8]>::trim_ascii);
        if let Some(word) = word.filter(|word| !word.is_empty()) {
            if index == 0 {
                return Some(word);
            }
            index -= 1;
        }
    }

    // 行の先頭から先頭までの範囲を、半分ずつに狭める
    let data = mapped(0);
    let (mut low, mut high) = (0, data.len());
    while low < high {
        let middle = (low + high) / 2;
        let start = data[..middle].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let end = data[middle..].iter().position(|&c| c == b'\n').map_or(data.len(), |i| middle + i);
        let line = &data[start..end];
        let tab = line.iter().position(|&c| c == b'\t')?;
        match line[..tab].cmp(reading) {
            core::cmp::Ordering::Less => low = end + 1,
            core::cmp::Ordering::Greater => high = start,
            core::cmp::Ordering::Equal => return line[tab + 1..].split(|&c| c == b'/').nth(index),
        }
    }
    None
}

fn scratch() -> Option<&'static mut sentence::Scratch> {
    unsafe {
        if SCRATCH == 0 {
            SCRATCH = reserve(core::mem::size_of::<sentence::Scratch>())?; // 0 で埋まっている
        }
        Some(&mut *(SCRATCH as *mut sentence::Scratch))
    }
}

// 言語モデルがなければ None（文の変換は、コストだけで選ぶ）
fn rerank() -> Option<&'static mut Rerank> {
    unsafe {
        if RERANK == 0 {
            RERANK = usize::MAX;
            let model = Model::open(mapped(2))?;
            let size = size_of::<Rerank>() + Rerank::bytes(&model.shape);
            let base = reserve(size)?; // 0 で埋まっている
            let mut arena = Arena { base, size, used: size_of::<Rerank>() };
            (base as *mut Rerank).write(Rerank::new(model, &mut arena)?);
            RERANK = base;
        }
        (RERANK != usize::MAX).then(|| &mut *(RERANK as *mut Rerank))
    }
}

// 文の変換（ime::protocol の形で out に書く）。書いた長さを返す。
// context は読みの手前にある文字、after は語の候補（ALTERNATIVE）のあとに続く文字
pub fn convert(context: &[u8], reading: &[u8], after: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    let user = user();
    let dictionary = sentence::Dictionary::open(mapped(1))?;
    let kind = request & (u64::MAX << 48);
    if !(kind == ALTERNATIVE || kind == RESIZE || request >> 16 == 0) {
        return None;
    }
    let scratch = scratch()?;
    // 上位の候補を、言語モデルで並べ直す
    let next = unsafe { &mut *(&raw mut NEXT) };
    next.iter_mut().for_each(|ahead| ahead.waiting = false);
    let ahead = &mut next[0];
    ahead.set(context, reading, after, request);
    if let Some(rerank) = rerank() {
        ahead.work(rerank, &dictionary, scratch, false, &mut || true);
        if let Some(records) = rerank.result(ahead.rank()) {
            out.get_mut(..records.len())?.copy_from_slice(records);
            return Some(records.len());
        }
    }
    if kind == ALTERNATIVE {
        return sentence::candidate(&dictionary, user, reading, request, out);
    }
    sentence::convert(&dictionary, user, reading, request, out, scratch)
}

// これから convert しそうな読みを、変換しそうな順に伝える（index は 0 から）。計算は idle が進める。
// index が 0 なら、前に伝えられた分は捨てる。空の読みは、何も計算しない
pub fn prepare(index: usize, context: &[u8], reading: &[u8], after: &[u8], request: u64) {
    let next = unsafe { &mut *(&raw mut NEXT) };
    if index == 0 {
        next.iter_mut().for_each(|ahead| ahead.waiting = false);
    }
    if let Some(ahead) = next.get_mut(index).filter(|_| !reading.is_empty()) {
        ahead.set(context, reading, after, request);
        ahead.waiting = true;
    }
}

// prepare の index 0 で伝えられた読みの計算が終わっているか
pub fn ready() -> bool {
    !unsafe { (*(&raw const NEXT))[0].waiting }
}

// idle で進める計算が残っているか
#[cfg(not(feature = "host"))]
pub fn busy() -> bool {
    unsafe { (*(&raw const NEXT)).iter().any(|ahead| ahead.waiting) }
}

// キーを待つ間に呼ぶ。prepare で伝えられた読みの計算を、少しだけ進める
pub fn idle() {
    let next = unsafe { &mut *(&raw mut NEXT) };
    let Some(index) = next.iter().position(|ahead| ahead.waiting) else { return };
    if map(1, false).is_none() || map(2, false).is_none() {
        return; // カーネルが読み終わってから計算する
    }
    let ahead = &mut next[index];
    ahead.waiting = false;
    let Some(dictionary) = sentence::Dictionary::open(mapped(1)) else { return };
    let (Some(scratch), Some(rerank)) = (scratch(), rerank()) else { return };
    let slice = unsafe {
        if SLICE_TICKS == 0 {
            SLICE_TICKS = (ticks_per_second() / SLICE).max(1);
        }
        SLICE_TICKS
    };
    let start = ticks();
    // いちばん変換しそうな読みのほかは、その計算の結果を捨てない範囲で進める
    ahead.waiting = !ahead.work(rerank, &dictionary, scratch, index != 0, &mut || ticks().wrapping_sub(start) < slice);
}
