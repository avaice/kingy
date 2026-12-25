// 文字単位の言語モデル。計算は整数だけで、tools/ime_lm_export.py の Packed.follow と同じ結果になる。
// 重みは、tools/bake_lm.py が 16 ビットに広げたファイル（system/lm.bin）をそのまま使う。

pub const NONE: u16 = u16::MAX;
pub const MAX_LENGTH: usize = 128;
const UNIT: u64 = 256; // 大きさをそろえたあとの値の倍率
const NARROW: i64 = 127; // 過去の文字ごとに覚える値の範囲
const Q: i64 = 1023; // 途中の値の範囲
const H: i64 = 4095;
const MAX_LAYERS: usize = 8;
const MAX_WIDTH: usize = 128;
// 64 × ln(1 + (i + 0.5) / 32)
const LN: [i32; 32] = [1, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18, 20, 21, 23, 24, 25, 27, 28, 29, 30, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42, 43, 44];
// 文字の様子
const QUEUED: u8 = 1; // 計算の列に入れた
const SCORED: u8 = 2; // score を出した
const READY: u8 = 4; // 計算が済んだ
const KEPT: u8 = 8; // sweep で残す

// 積和（重み × 入力の和）。どの機械でも同じ値を返す。
pub fn i8_i16(w: &[i8], x: &[i16]) -> i32 {
    let mut sum = 0i32;
    for (&w, &x) in w.iter().zip(x) {
        sum = sum.wrapping_add(w as i32 * x as i32);
    }
    sum
}

pub fn i16_i16(w: &[i16], x: &[i16]) -> i32 {
    let mut sum = 0i32;
    for (&w, &x) in w.iter().zip(x) {
        sum = sum.wrapping_add(w as i32 * x as i32);
    }
    sum
}

#[cfg(target_arch = "x86")]
pub fn mmx_i16_i16(w: &[i16], x: &[i16]) -> i32 {
    let len = w.len().min(x.len()) & !7;
    if len == 0 {
        return i16_i16(w, x);
    }
    let result: u32;
    unsafe {
        core::arch::asm!(
            "pxor mm0, mm0",
            "pxor mm4, mm4",
            "2:",
            "movq mm1, [{w} + {i}*2]",
            "movq mm3, [{w} + {i}*2 + 8]",
            "pmaddwd mm1, [{x} + {i}*2]",
            "pmaddwd mm3, [{x} + {i}*2 + 8]",
            "paddd mm0, mm1",
            "paddd mm4, mm3",
            "add {i}, 8",
            "cmp {i}, {n}",
            "jb 2b",
            "paddd mm0, mm4",
            "movq mm1, mm0",
            "psrlq mm1, 32",
            "paddd mm0, mm1",
            "movd {r:e}, mm0",
            "emms",
            w = in(reg) w.as_ptr(),
            x = in(reg) x.as_ptr(),
            n = in(reg) len,
            i = inout(reg) 0usize => _,
            r = out(reg) result,
            out("mm0") _, out("mm1") _, out("mm2") _, out("mm3") _,
            out("mm4") _, out("mm5") _, out("mm6") _, out("mm7") _,
            options(nostack, readonly),
        );
    }
    (result as i32).wrapping_add(i16_i16(&w[len..], &x[len..]))
}

#[cfg(target_arch = "x86_64")]
pub fn sse2_i8_i16(w: &[i8], x: &[i16]) -> i32 {
    use core::arch::x86_64::*;
    let len = w.len().min(x.len()) & !15;
    unsafe {
        let zero = _mm_setzero_si128();
        let mut sum = zero;
        let mut i = 0;
        while i < len {
            let bytes = _mm_loadu_si128(w.as_ptr().add(i).cast());
            let sign = _mm_cmpgt_epi8(zero, bytes);
            let low = _mm_madd_epi16(_mm_unpacklo_epi8(bytes, sign), _mm_loadu_si128(x.as_ptr().add(i).cast()));
            let high = _mm_madd_epi16(_mm_unpackhi_epi8(bytes, sign), _mm_loadu_si128(x.as_ptr().add(i + 8).cast()));
            sum = _mm_add_epi32(sum, _mm_add_epi32(low, high));
            i += 16;
        }
        let mut out = [0i32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), sum);
        out.iter().fold(i8_i16(&w[len..], &x[len..]), |sum, &lane| sum.wrapping_add(lane))
    }
}


#[cfg(target_arch = "x86_64")]
pub fn sse2_i16_i16(w: &[i16], x: &[i16]) -> i32 {
    use core::arch::x86_64::*;
    let len = w.len().min(x.len()) & !15;
    unsafe {
        let (mut a, mut b) = (_mm_setzero_si128(), _mm_setzero_si128());
        let mut i = 0;
        while i < len {
            a = _mm_add_epi32(a, _mm_madd_epi16(_mm_loadu_si128(w.as_ptr().add(i).cast()), _mm_loadu_si128(x.as_ptr().add(i).cast())));
            b = _mm_add_epi32(b, _mm_madd_epi16(_mm_loadu_si128(w.as_ptr().add(i + 8).cast()), _mm_loadu_si128(x.as_ptr().add(i + 8).cast())));
            i += 16;
        }
        let mut out = [0i32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), _mm_add_epi32(a, b));
        out.iter().fold(i16_i16(&w[len..], &x[len..]), |sum, &lane| sum.wrapping_add(lane))
    }
}

trait Weight: Copy + 'static {
    fn dot(w: &[Self], x: &[i16]) -> i32;
}

impl Weight for i8 {
    fn dot(w: &[Self], x: &[i16]) -> i32 {
        #[cfg(target_arch = "x86_64")]
        return sse2_i8_i16(w, x);
        #[cfg(not(target_arch = "x86_64"))]
        i8_i16(w, x)
    }
}

impl Weight for i16 {
    fn dot(w: &[Self], x: &[i16]) -> i32 {
        #[cfg(target_arch = "x86_64")]
        return sse2_i16_i16(w, x);
        #[cfg(target_arch = "x86")]
        return mmx_i16_i16(w, x);
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        i16_i16(w, x)
    }
}

#[derive(Clone, Copy)]
pub struct Shape {
    pub layers: usize,
    pub d: usize,       // 一文字を表す数の個数
    pub kv: usize,      // 過去の文字ごとに覚えておく数の個数（層ごと、二組）
    pub heads: usize,
    pub hidden: usize,
    pub classes: usize, // 出力は「文字の組 → 組の中の文字」の二段
    pub members: usize,
}

impl Shape {
    // 文字一つを覚えておくのに使うバイト数。
    pub fn node(&self) -> usize {
        2 * self.layers * self.kv + self.d + 21
    }
}

// 0 で埋まった場所（予約したばかりのメモリ）を、端から切り分ける。
pub struct Arena {
    pub base: usize,
    pub size: usize,
    pub used: usize,
}

impl Arena {
    pub fn take<T>(&mut self, count: usize) -> Option<&'static mut [T]> {
        let start = self.used.next_multiple_of(16);
        let end = start.checked_add(count.checked_mul(size_of::<T>())?)?;
        if end > self.size {
            return None;
        }
        self.used = end;
        // T は整数だけ
        Some(unsafe { core::slice::from_raw_parts_mut((self.base + start) as *mut T, count) })
    }
}

// 行ごとに倍率を持つ行列。(行と入力の積和 × 行の倍率) >> shift が出力になる。
#[derive(Clone, Copy)]
struct Matrix<W: Weight> {
    weights: &'static [W],
    scale: &'static [u16],
    shift: u32,
}

impl<W: Weight> Matrix<W> {
    const EMPTY: Self = Self { weights: &[], scale: &[], shift: 0 };

    fn apply(&self, x: &[i16], mut each: impl FnMut(usize, i64)) {
        for (index, (row, &scale)) in self.weights.chunks_exact(x.len()).zip(self.scale).enumerate() {
            each(index, (W::dot(row, x) as i64 * scale as i64) >> self.shift);
        }
    }
}

// lm.bin を先頭から読む。配列は 4 バイトの境界から始まる。
struct Reader {
    data: &'static [u8],
    at: usize,
}

impl Reader {
    fn take<T: Copy>(&mut self, count: usize) -> Option<&'static [T]> {
        let start = self.at.next_multiple_of(4);
        let bytes = self.data.get(start..start.checked_add(count.checked_mul(size_of::<T>())?)?)?;
        self.at = start + bytes.len();
        // T は整数だけ
        let (before, values, _) = unsafe { bytes.align_to::<T>() };
        (before.is_empty() && values.len() == count).then_some(values)
    }
}

pub struct Model {
    pub shape: Shape,
    pub length: usize, // 一度に読ませられる文字数
    chars: &'static [u32], // 番号 2 からの文字
    order: &'static [u16], // chars の位置を、文字コードの順に並べたもの
    embed: &'static [i8],
    enter: (&'static [u16], u32), // 文字を読ませるときの、行ごとの倍率とずらす数
    leave: (&'static [u16], u32), // 次の文字を当てるときの、行ごとの倍率とずらす数
    position: &'static [i16],
    layers: [[Matrix<i16>; 6]; MAX_LAYERS], // q k v o up down
    look: [(i64, u32); MAX_LAYERS],
    gain: (&'static [i16], u32),
    classes: Matrix<i8>,
}

impl Model {
    // system/lm.bin（tools/bake_lm.py）。data は 4 バイトの境界に置く。
    pub fn open(data: &'static [u8]) -> Option<Self> {
        let mut reader = Reader { data, at: 0 };
        if reader.take::<u8>(4)? != b"KLM2" {
            return None;
        }
        let head = reader.take::<u32>(9)?;
        let [layers, d, kv, hidden, heads, classes, members, length, count] = core::array::from_fn(|index| head[index] as usize);
        let size = classes.checked_mul(members)?;
        if layers == 0 || layers > MAX_LAYERS || heads == 0 || d == 0 || d % heads != 0 || d / heads > MAX_WIDTH || kv == 0 || kv % (d / heads) != 0
            || heads % (kv / (d / heads)) != 0 || length == 0 || length > MAX_LENGTH || count.checked_add(2)? != size || size > 1 << 16
        {
            return None;
        }
        let shifts = reader.take::<u8>(4)?;
        let mut each = [(&[][..], 0); MAX_LAYERS];
        for slot in &mut each[..layers] {
            *slot = (reader.take::<u8>(7)?, reader.take::<u16>(1)?[0]);
        }
        let (chars, order) = (reader.take::<u32>(count)?, reader.take::<u16>(count)?);
        let embed = reader.take::<i8>(size * d)?;
        let (enter, leave) = (reader.take::<u16>(size)?, reader.take::<u16>(size)?);
        let position = reader.take::<i16>(length * d)?;
        let mut model = Self {
            shape: Shape { layers, d, kv, heads, hidden, classes, members },
            length,
            chars,
            order,
            embed,
            enter: (enter, shifts[0] as u32),
            leave: (leave, shifts[1] as u32),
            position,
            layers: [[Matrix::EMPTY; 6]; MAX_LAYERS],
            look: [(0, 0); MAX_LAYERS],
            gain: (&[], shifts[2] as u32),
            classes: Matrix::EMPTY,
        };
        for (layer, (shifts, look)) in each[..layers].iter().enumerate() {
            for (index, (rows, columns)) in [(d, d), (kv, d), (kv, d), (d, d), (hidden, d), (d, hidden)].into_iter().enumerate() {
                model.layers[layer][index] = Matrix { weights: reader.take(rows.checked_mul(columns)?)?, scale: reader.take(rows)?, shift: shifts[index] as u32 };
            }
            model.look[layer] = (*look as i64, shifts[6] as u32);
        }
        model.gain.0 = reader.take(d)?;
        model.classes = Matrix { weights: reader.take(classes * d)?, scale: reader.take(classes)?, shift: shifts[3] as u32 };
        Some(model)
    }

    // 文字の番号。改行は 0、一覧にない文字は 1。
    pub fn id(&self, ch: char) -> u16 {
        if ch == '\n' {
            return 0;
        }
        match self.order.binary_search_by_key(&(ch as u32), |&index| self.chars[index as usize]) {
            Ok(at) => self.order[at] + 2,
            Err(_) => 1,
        }
    }
}

pub struct Engine {
    pub model: Model,
    exp: [u16; 256],
    // 読ませた文字の木。0 番が根
    pub len: usize,
    parent: &'static mut [u16],
    depth: &'static mut [u16],
    ch: &'static mut [u16],
    first: &'static mut [u16],
    next: &'static mut [u16],
    state: &'static mut [u8],
    pub score: &'static mut [i32], // 親のあとにこの文字が続く確からしさの対数（1/64 単位。0 以下）
    keys: &'static mut [i8],
    values: &'static mut [i8],
    last: &'static mut [i8],
    moved: &'static mut [u16],
    // これから計算する文字（先に入れたものから）
    queue: &'static mut [u16],
    head: usize,
    tail: usize,
    // 計算の途中
    layer: usize,
    stage: usize,
    x: &'static mut [i32],
    n: &'static mut [i16],
    q: &'static mut [i16],
    mixed: &'static mut [i16],
    h: &'static mut [i16],
    wide: &'static mut [i16],
    logits: &'static mut [i32],
    path: [u16; MAX_LENGTH],
    looks: [i32; MAX_LENGTH],
    pub steps: u64,
}

fn isqrt(value: u64) -> u64 {
    if value < 2 {
        return value;
    }
    let mut x = 1u64 << ((64 - value.leading_zeros()).div_ceil(2));
    loop {
        let y = (x + value / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

// 二乗平均の平方根が UNIT になるように、大きさをそろえる。
fn norm(x: &[i32], out: &mut [i16]) {
    let squares: u64 = x.iter().map(|&v| (v as i64 * v as i64) as u64).sum();
    let scale = ((UNIT << 24) / (isqrt(squares / x.len() as u64) + 1)) as i64;
    for (out, &v) in out.iter_mut().zip(x) {
        *out = ((v as i64 * scale) >> 24) as i16;
    }
}

// logits から target を選ぶ確からしさの対数（1/64 単位）。
fn pick(exp: &[u16; 256], logits: &[i32], target: usize) -> i32 {
    let top = logits.iter().copied().max().unwrap_or(0);
    let total: u32 = logits.iter().map(|&logit| exp[((top - logit + 2) >> 2).clamp(0, 255) as usize] as u32).sum();
    let bits = 31 - total.leading_zeros() as i32;
    logits[target] - top - (((bits - 15) * 2839) >> 6) - LN[((total >> (bits - 5)) - 32) as usize]
}

impl Engine {
    // nodes は、覚えておく文字の数。
    pub fn new(model: Model, nodes: usize, arena: &mut Arena) -> Option<Self> {
        let shape = model.shape;
        let mut exp = [0u16; 256];
        // exp(-i / 16) を 15 ビットの小数で。
        let mut value = 32768u32 << 8;
        for slot in &mut exp {
            *slot = (value >> 8) as u16;
            value = (value as u64 * 61565 / 65536) as u32; // exp(-1/16) ≈ 0.93941
        }
        let mut engine = Self {
            model,
            exp,
            len: 0,
            parent: arena.take(nodes)?,
            depth: arena.take(nodes)?,
            ch: arena.take(nodes)?,
            first: arena.take(nodes)?,
            next: arena.take(nodes)?,
            state: arena.take(nodes)?,
            score: arena.take(nodes)?,
            keys: arena.take(nodes * shape.layers * shape.kv)?,
            values: arena.take(nodes * shape.layers * shape.kv)?,
            last: arena.take(nodes * shape.d)?,
            moved: arena.take(nodes)?,
            queue: arena.take(nodes)?,
            head: 0,
            tail: 0,
            layer: 0,
            stage: 0,
            x: arena.take(shape.d)?,
            n: arena.take(shape.d)?,
            q: arena.take(shape.d)?,
            mixed: arena.take(shape.d)?,
            h: arena.take(shape.hidden)?,
            wide: arena.take(shape.d)?,
            logits: arena.take(shape.classes.max(shape.members))?,
            path: [0; MAX_LENGTH],
            looks: [0; MAX_LENGTH],
            steps: 0,
        };
        engine.start(0);
        Some(engine)
    }

    // 木を根から作り直す。first は最初の文字。
    pub fn start(&mut self, first: u16) {
        self.len = 1;
        (self.parent[0], self.depth[0], self.ch[0], self.state[0]) = (NONE, 0, first, QUEUED);
        (self.first[0], self.next[0]) = (NONE, NONE);
        self.queue[0] = 0;
        (self.head, self.tail) = (0, 1);
        (self.layer, self.stage) = (0, 0);
    }

    // node と、根までの文字に、残す印を付ける。
    pub fn mark(&mut self, node: u16) {
        let mut at = node;
        while at != NONE && self.state[at as usize] & KEPT == 0 {
            self.state[at as usize] |= KEPT;
            at = self.parent[at as usize];
        }
    }

    // mark した文字（根を含む）だけを残して、番号を詰める。並びは変わらない。新しい番号は moved で引く。
    pub fn sweep(&mut self) {
        let Shape { layers, d, kv, .. } = self.model.shape;
        let span = layers * kv;
        (self.head, self.tail) = (0, 0);
        (self.layer, self.stage) = (0, 0);
        let mut to = 0;
        // 親は子より前の番号なので、前から順に詰められる。
        for from in 0..self.len {
            let state = self.state[from];
            if state & KEPT == 0 {
                continue;
            }
            self.moved[from] = to as u16;
            let parent = if self.parent[from] == NONE { NONE } else { self.moved[self.parent[from] as usize] };
            (self.parent[to], self.depth[to], self.ch[to], self.score[to]) = (parent, self.depth[from], self.ch[from], self.score[from]);
            (self.first[to], self.next[to]) = (NONE, NONE);
            if parent != NONE {
                self.next[to] = self.first[parent as usize];
                self.first[parent as usize] = to as u16;
            }
            if state & READY != 0 && to != from {
                self.keys.copy_within(from * span..(from + 1) * span, to * span);
                self.values.copy_within(from * span..(from + 1) * span, to * span);
                self.last.copy_within(from * d..(from + 1) * d, to * d);
            }
            self.state[to] = state & (SCORED | READY);
            if state & (QUEUED | READY) == QUEUED {
                self.state[to] |= QUEUED;
                self.queue[self.tail] = to as u16;
                self.tail += 1;
            }
            to += 1;
        }
        self.len = to;
    }

    // sweep の前に node だった文字の、今の番号。
    pub fn moved(&self, node: u16) -> u16 {
        self.moved[node as usize]
    }

    // 木がいっぱいで、文字を足せない。
    pub fn full(&self) -> bool {
        self.len == self.parent.len()
    }

    pub fn child(&self, parent: u16, ch: u16) -> Option<u16> {
        let mut node = self.first[parent as usize];
        while node != NONE {
            if self.ch[node as usize] == ch {
                return Some(node);
            }
            node = self.next[node as usize];
        }
        None
    }

    fn create(&mut self, parent: u16, ch: u16) -> u16 {
        let node = self.len;
        self.len += 1;
        self.parent[node] = parent;
        self.depth[node] = self.depth[parent as usize] + 1;
        self.ch[node] = ch;
        self.first[node] = NONE;
        self.next[node] = self.first[parent as usize];
        self.first[parent as usize] = node as u16;
        self.state[node] = 0;
        node as u16
    }

    // parent のあとに ch を読ませる（full でなく、深さが length に届かないとき）。計算は run がする。parent は、先に計算の列に入れておく。
    pub fn add(&mut self, parent: u16, ch: u16) -> u16 {
        let node = self.create(parent, ch);
        self.want(node);
        node
    }

    // parent（計算の済んだ文字）のあとに ch が続くところ。score だけを出し、その先の計算は want するまでしない。
    // なければ作る（add と同じ条件のとき）。
    pub fn grow(&mut self, parent: u16, ch: u16) -> u16 {
        let node = match self.child(parent, ch) {
            Some(node) => node,
            None => self.create(parent, ch),
        };
        if self.state[node as usize] & SCORED == 0 {
            self.score[node as usize] = self.follow(parent, ch);
            self.state[node as usize] |= SCORED;
        }
        node
    }

    // node を計算の列に入れる（まだなら）。親は、先に入れておく。
    pub fn want(&mut self, node: u16) {
        if self.state[node as usize] & (QUEUED | READY) == 0 {
            self.state[node as usize] |= QUEUED;
            self.queue[self.tail] = node;
            self.tail += 1;
        }
    }

    pub fn ready(&self, node: u16) -> bool {
        self.state[node as usize] & READY != 0
    }

    // parent（計算の済んだ文字）のあとに ch が続く確からしさの対数（1/64 単位）。
    fn follow(&mut self, parent: u16, ch: u16) -> i32 {
        let Shape { d, classes, members, .. } = self.model.shape;
        for (wide, &value) in self.wide.iter_mut().zip(&self.last[parent as usize * d..][..d]) {
            *wide = value as i16;
        }
        let (group, member) = (ch as usize / members, ch as usize % members);
        self.model.classes.apply(self.wide, |index, value| self.logits[index] = value as i32);
        let first = pick(&self.exp, &self.logits[..classes], group);
        let (scales, shift) = self.model.leave;
        let rows = &self.model.embed[group * members * d..][..members * d];
        for ((row, &scale), logit) in rows.chunks_exact(d).zip(&scales[group * members..]).zip(self.logits.iter_mut()) {
            *logit = ((<i8 as Weight>::dot(row, self.wide) as i64 * scale as i64) >> shift) as i32;
        }
        first + pick(&self.exp, &self.logits[..members], member)
    }

    // 待っている文字を、more が false を返すまで計算する。全部終われば true。
    pub fn run(&mut self, more: &mut dyn FnMut() -> bool) -> bool {
        let Shape { layers, d, kv, heads, .. } = self.model.shape;
        let width = d / heads; // 一つの見方が使う数の個数
        let groups = kv / width;
        while self.head < self.tail {
            let node = self.queue[self.head] as usize;
            if self.layer == 0 && self.stage == 0 {
                let (ch, depth) = (self.ch[node] as usize, self.depth[node] as usize);
                let (scale, shift) = (self.model.enter.0[ch] as i64, self.model.enter.1);
                let rows = self.model.embed[ch * d..][..d].iter().zip(&self.model.position[depth * d..][..d]);
                for (x, (&e, &p)) in self.x.iter_mut().zip(rows) {
                    *x = ((e as i64 * scale) >> shift) as i32 + p as i32;
                }
                if self.parent[node] != NONE && self.state[node] & SCORED == 0 {
                    self.score[node] = self.follow(self.parent[node], self.ch[node]);
                    self.state[node] |= SCORED;
                }
                // 根からこの文字までの道
                let mut count = 0;
                let mut at = node as u16;
                while at != NONE {
                    self.path[count] = at;
                    count += 1;
                    at = self.parent[at as usize];
                }
            }
            let count = self.depth[node] as usize + 1;
            let own = (node * layers + self.layer) * kv;
            let matrices = self.model.layers[self.layer];
            match self.stage {
                0 => {
                    norm(self.x, self.n);
                    matrices[0].apply(self.n, |index, value| self.q[index] = value.clamp(-Q, Q) as i16);
                    matrices[1].apply(self.n, |index, value| self.keys[own + index] = value.clamp(-NARROW, NARROW) as i8);
                    matrices[2].apply(self.n, |index, value| self.values[own + index] = value.clamp(-NARROW, NARROW) as i8);
                }
                1 => {
                    // 過去の文字それぞれを、どれだけ見るか。
                    let (scale, shift) = self.model.look[self.layer];
                    let half = if shift > 0 { 1i64 << (shift - 1) } else { 0 };
                    for head in 0..heads {
                        let group = head * groups / heads;
                        let q = &self.q[head * width..][..width];
                        let looks = &mut self.looks[..count];
                        for (look, &at) in looks.iter_mut().zip(&self.path[..count]) {
                            let key = (at as usize * layers + self.layer) * kv + group * width;
                            *look = <i8 as Weight>::dot(&self.keys[key..key + width], q);
                        }
                        let top = looks.iter().copied().max().unwrap_or(0);
                        let mut sum = 0u32;
                        for look in looks.iter_mut() {
                            *look = self.exp[(((top - *look) as i64 * scale + half) >> shift).clamp(0, 255) as usize] as i32;
                            sum += *look as u32;
                        }
                        let mut out = [0i32; MAX_WIDTH];
                        for (&weight, &at) in looks.iter().zip(&self.path[..count]) {
                            let value = (at as usize * layers + self.layer) * kv + group * width;
                            for (out, &v) in out[..width].iter_mut().zip(&self.values[value..value + width]) {
                                *out += weight * v as i32;
                            }
                        }
                        // 4 ビットの小数を付ける。
                        let whole = (sum >> 4) as i32;
                        for (mixed, &out) in self.mixed[head * width..][..width].iter_mut().zip(&out[..width]) {
                            *mixed = (out / whole) as i16;
                        }
                    }
                    matrices[3].apply(self.mixed, |index, value| self.x[index] += value as i32);
                }
                2 => {
                    norm(self.x, self.n);
                    matrices[4].apply(self.n, |index, value| self.h[index] = value.clamp(0, H) as i16);
                }
                _ => matrices[5].apply(self.h, |index, value| self.x[index] += value as i32),
            }
            self.stage += 1;
            if self.stage == 4 {
                self.stage = 0;
                self.layer += 1;
                if self.layer == layers {
                    self.layer = 0;
                    norm(self.x, self.n);
                    let (gain, shift) = self.model.gain;
                    for ((last, &n), &gain) in self.last[node * d..][..d].iter_mut().zip(self.n.iter()).zip(gain) {
                        *last = ((n as i32 * gain as i32) >> shift).clamp(-127, 127) as i8;
                    }
                    self.state[node] |= READY;
                    self.head += 1;
                    self.steps += 1;
                }
            }
            if self.head < self.tail && !more() {
                return false;
            }
        }
        true
    }
}
