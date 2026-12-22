// 文字の言語モデルと同じ形の計算（重みは乱数）。速さを測るためのもので、出てくる数に意味はない。
// 計算は整数だけで、どの機械でも同じ結果になる。
use crate::kernels;

pub const MAX_PATH: usize = 256; // 文脈と入力をあわせた文字数の上限
const EMBED_ROWS: usize = 1024;
pub const NONE: u16 = u16::MAX;

pub trait Weight: Copy + 'static {
    const NAME: &'static str;
    fn narrow(value: i32) -> Self;
    fn widen(self) -> i32;
    fn dot(w: &[Self], x: &[i16]) -> i32;
}

impl Weight for i8 {
    const NAME: &'static str = "w8";
    fn narrow(value: i32) -> Self {
        value.clamp(-127, 127) as i8
    }
    fn widen(self) -> i32 {
        self as i32
    }
    fn dot(w: &[Self], x: &[i16]) -> i32 {
        #[cfg(target_arch = "x86_64")]
        return kernels::sse2_i8_i16(w, x);
        #[cfg(not(target_arch = "x86_64"))]
        kernels::i8_i16(w, x)
    }
}

impl Weight for i16 {
    const NAME: &'static str = "w16";
    fn narrow(value: i32) -> Self {
        value.clamp(-127, 127) as i16
    }
    fn widen(self) -> i32 {
        self as i32
    }
    fn dot(w: &[Self], x: &[i16]) -> i32 {
        #[cfg(target_arch = "x86_64")]
        return kernels::sse2_i16_i16(w, x);
        #[cfg(target_arch = "x86")]
        return kernels::mmx_i16_i16(w, x);
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        kernels::i16_i16(w, x)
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
    pub fn layer(&self) -> usize {
        2 * self.d * self.d + 2 * self.kv * self.d + 2 * self.hidden * self.d
    }

    // 一文字読むときの積和（過去の文字を見る分と、出力の分は別）。
    pub fn body(&self) -> usize {
        self.layers * self.layer()
    }

    pub fn output(&self) -> usize {
        (self.classes + self.members) * self.d
    }

    pub fn weights(&self) -> usize {
        self.body() + self.output()
    }

    // 文字一つを覚えておくのに使うバイト数。
    pub fn node<W>(&self) -> usize {
        2 * self.layers * self.kv * size_of::<W>() + 2 * self.d + 15
    }
}

// 0 で埋まった場所を借りる。
pub struct Arena {
    pub base: usize,
    pub size: usize,
    pub used: usize,
}

impl Arena {
    pub fn take<T>(&mut self, count: usize) -> &'static mut [T] {
        let start = self.used.next_multiple_of(16);
        let bytes = count * size_of::<T>();
        assert!(start + bytes <= self.size, "arena");
        self.used = start + bytes;
        unsafe {
            core::ptr::write_bytes((self.base + start) as *mut u8, 0, bytes);
            core::slice::from_raw_parts_mut((self.base + start) as *mut T, count)
        }
    }
}

pub struct Engine<W: Weight> {
    pub shape: Shape,
    weights: &'static [W],
    embed: &'static [i16],
    exp: [u16; 256],
    // 読ませた文字の木。0 番が根
    pub len: usize,
    parent: &'static mut [u16],
    depth: &'static mut [u16],
    ch: &'static mut [u16],
    first: &'static mut [u16],
    next: &'static mut [u16],
    ready: &'static mut [u8],
    pub score: &'static mut [i32], // 親のあとにこの文字が続く確からしさ
    keys: &'static mut [W],
    values: &'static mut [W],
    hidden: &'static mut [i16],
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
    att: &'static mut [i16],
    acc: &'static mut [i32],
    h: &'static mut [i16],
    path: &'static mut [u16],
    mix: &'static mut [i32],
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

// 大きさをそろえて、-127〜127 に収める。
fn norm(x: &[i32], out: &mut [i16]) {
    let squares: u64 = x.iter().map(|&v| ((v >> 4) as i64 * (v >> 4) as i64) as u64).sum();
    let scale = isqrt(squares / x.len() as u64) as i32 + 1;
    for (out, &v) in out.iter_mut().zip(x) {
        *out = ((v >> 4) * 48 / scale).clamp(-127, 127) as i16;
    }
}

impl<W: Weight> Engine<W> {
    pub fn new(shape: Shape, nodes: usize, arena: &mut Arena) -> Self {
        let weights = arena.take::<W>(shape.weights());
        let embed = arena.take::<i16>(EMBED_ROWS * shape.d);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for weight in weights.iter_mut() {
            *weight = W::narrow((next() % 255) as i32 - 127);
        }
        for value in embed.iter_mut() {
            *value = (next() % 255) as i16 - 127;
        }
        let mut exp = [0u16; 256];
        // exp(-i / 16) を 15 ビットの小数で。
        let mut value = 32768u32 << 8;
        for slot in &mut exp {
            *slot = (value >> 8) as u16;
            value = (value as u64 * 61565 / 65536) as u32; // exp(-1/16) ≈ 0.93941
        }
        let mut engine = Self {
            shape,
            weights,
            embed,
            exp,
            len: 0,
            parent: arena.take(nodes),
            depth: arena.take(nodes),
            ch: arena.take(nodes),
            first: arena.take(nodes),
            next: arena.take(nodes),
            ready: arena.take(nodes),
            score: arena.take(nodes),
            keys: arena.take(nodes * shape.layers * shape.kv),
            values: arena.take(nodes * shape.layers * shape.kv),
            hidden: arena.take(nodes * shape.d),
            queue: arena.take(nodes),
            head: 0,
            tail: 0,
            layer: 0,
            stage: 0,
            x: arena.take(shape.d),
            n: arena.take(shape.d),
            q: arena.take(shape.d),
            att: arena.take(shape.d),
            acc: arena.take(shape.hidden.max(shape.d).max(shape.classes + shape.members)),
            h: arena.take(shape.hidden),
            path: arena.take(MAX_PATH),
            mix: arena.take(shape.heads * MAX_PATH),
            steps: 0,
        };
        engine.reset(0);
        engine
    }

    // 木を、先頭の keep 個（一本の鎖になっている文脈）だけにする。0 なら根から作り直す。
    pub fn reset(&mut self, keep: usize) {
        if keep == 0 {
            self.len = 1;
            (self.parent[0], self.depth[0], self.ch[0], self.ready[0]) = (NONE, 0, 0, 0);
            self.queue[0] = 0;
            (self.head, self.tail) = (0, 1);
        } else {
            self.len = keep;
            (self.head, self.tail) = (0, 0);
        }
        self.first[self.len - 1] = NONE;
        self.next[self.len - 1] = NONE;
        (self.layer, self.stage) = (0, 0);
    }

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

    // parent のあとに ch を読ませる。計算は run がする。
    pub fn add(&mut self, parent: u16, ch: u16) -> u16 {
        let node = self.len;
        self.len += 1;
        self.parent[node] = parent;
        self.depth[node] = self.depth[parent as usize] + 1;
        self.ch[node] = ch;
        self.first[node] = NONE;
        self.next[node] = self.first[parent as usize];
        self.first[parent as usize] = node as u16;
        self.ready[node] = 0;
        self.queue[self.tail] = node as u16;
        self.tail += 1;
        node as u16
    }

    pub fn waiting(&self) -> usize {
        self.tail - self.head
    }

    fn matrix(&self, layer: usize, index: usize) -> &'static [W] {
        let Shape { d, kv, hidden, .. } = self.shape;
        let sizes = [d * d, kv * d, kv * d, d * d, hidden * d, d * hidden];
        let start = layer * self.shape.layer() + sizes[..index].iter().sum::<usize>();
        &self.weights[start..start + sizes[index]]
    }

    // 親のあとに ch が続く確からしさ（大きいほど確か）。
    pub fn follow(&mut self, parent: u16, ch: u16) -> i32 {
        let Shape { d, classes, members, .. } = self.shape;
        let hidden = &self.hidden[parent as usize * d..][..d];
        let table = &self.weights[self.shape.body()..];
        for (row, acc) in table.chunks_exact(d).zip(self.acc[..classes + members].iter_mut()) {
            *acc = W::dot(row, hidden);
        }
        let mut total = 0;
        for (logits, target) in [(&self.acc[..classes], ch as usize % classes), (&self.acc[classes..classes + members], ch as usize / classes % members)] {
            let top = logits.iter().copied().max().unwrap_or(0);
            let sum: u32 = logits.iter().map(|&logit| self.exp[((top - logit) >> 9).clamp(0, 255) as usize] as u32).sum();
            // log2(sum) を 4 ビットの小数で。
            let bits = 31 - sum.leading_zeros() as i32;
            let log = bits * 16 + ((sum >> (bits - 4).max(0)) & 15) as i32;
            total += -((top - logits[target]) >> 9) - log;
        }
        total
    }

    // 待っている文字を、more が false を返すまで計算する。全部終われば true。
    pub fn run(&mut self, more: &mut dyn FnMut() -> bool) -> bool {
        let Shape { layers, d, kv, heads, hidden, .. } = self.shape;
        let width = d / heads; // 一つの見方が使う数の個数
        let groups = kv / width;
        while self.head < self.tail {
            let node = self.queue[self.head] as usize;
            if self.layer == 0 && self.stage == 0 {
                let row = self.ch[node] as usize % EMBED_ROWS * d;
                let depth = self.depth[node] as usize;
                for (index, (x, &e)) in self.x.iter_mut().zip(&self.embed[row..row + d]).enumerate() {
                    *x = (e as i32 + ((depth * 37 + index * 11) % 64) as i32 - 32) << 4;
                }
                if self.parent[node] != NONE {
                    self.score[node] = self.follow(self.parent[node], self.ch[node]);
                }
                // 根からこの文字までの道
                let mut count = 0;
                let mut at = node as u16;
                while at != NONE && count < MAX_PATH {
                    self.path[count] = at;
                    count += 1;
                    at = self.parent[at as usize];
                }
            }
            let count = (self.depth[node] as usize + 1).min(MAX_PATH);
            let own = (node * layers + self.layer) * kv;
            match self.stage {
                0 => {
                    norm(self.x, self.n);
                    for (row, q) in self.matrix(self.layer, 0).chunks_exact(d).zip(self.q.iter_mut()) {
                        *q = (W::dot(row, self.n) >> 9).clamp(-127, 127) as i16;
                    }
                    for (row, key) in self.matrix(self.layer, 1).chunks_exact(d).zip(self.keys[own..own + kv].iter_mut()) {
                        *key = W::narrow(W::dot(row, self.n) >> 9);
                    }
                    for (row, value) in self.matrix(self.layer, 2).chunks_exact(d).zip(self.values[own..own + kv].iter_mut()) {
                        *value = W::narrow(W::dot(row, self.n) >> 9);
                    }
                }
                1 => {
                    // 過去の文字それぞれを、どれだけ見るか。
                    for head in 0..heads {
                        let group = head * groups / heads;
                        let q = &self.q[head * width..][..width];
                        let scores = &mut self.mix[head * MAX_PATH..][..count];
                        for (score, &at) in scores.iter_mut().zip(&self.path[..count]) {
                            let key = (at as usize * layers + self.layer) * kv + group * width;
                            *score = W::dot(&self.keys[key..key + width], q);
                        }
                        let top = scores.iter().copied().max().unwrap_or(0);
                        let mut sum = 0u32;
                        for score in scores.iter_mut() {
                            *score = self.exp[((top - *score) >> 9).clamp(0, 255) as usize] as i32;
                            sum += *score as u32;
                        }
                        let mut out = [0i32; 128];
                        for (&weight, &at) in scores.iter().zip(&self.path[..count]) {
                            let value = (at as usize * layers + self.layer) * kv + group * width;
                            for (out, &v) in out[..width].iter_mut().zip(&self.values[value..value + width]) {
                                *out += weight * v.widen();
                            }
                        }
                        for (att, &out) in self.att[head * width..][..width].iter_mut().zip(&out[..width]) {
                            *att = (out / sum.max(1) as i32).clamp(-127, 127) as i16;
                        }
                    }
                    for (row, x) in self.matrix(self.layer, 3).chunks_exact(d).zip(self.x.iter_mut()) {
                        *x += W::dot(row, self.att) >> 5;
                    }
                }
                2 => {
                    norm(self.x, self.n);
                    for (row, h) in self.matrix(self.layer, 4).chunks_exact(d).zip(self.h.iter_mut()) {
                        *h = (W::dot(row, self.n) >> 9).clamp(0, 127) as i16;
                    }
                }
                _ => {
                    for (row, x) in self.matrix(self.layer, 5).chunks_exact(hidden).zip(self.x.iter_mut()) {
                        *x += W::dot(row, self.h) >> 5;
                    }
                }
            }
            self.stage += 1;
            if self.stage == 4 {
                self.stage = 0;
                self.layer += 1;
                if self.layer == layers {
                    self.layer = 0;
                    norm(self.x, &mut self.hidden[node * d..][..d]);
                    self.ready[node] = 1;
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

    // 計算の結果が機械によらず同じかを確かめるための値。
    pub fn sum(&self) -> i64 {
        self.hidden[..self.len * self.shape.d].iter().map(|&v| v as i64).sum::<i64>()
            + self.score[..self.len].iter().map(|&v| v as i64).sum::<i64>()
    }
}
