// 文字単位の言語モデル。計算は整数だけで、tools/ime_lm_export.py の Packed.follow と同じ結果になる。
use crate::kernels;

pub const NONE: u16 = u16::MAX;
const UNIT: u64 = 256; // 大きさをそろえたあとの値の倍率
const NARROW: i64 = 127; // 過去の文字ごとに覚える値の範囲
const Q: i64 = 1023; // 途中の値の範囲
const H: i64 = 4095;
const MAX_LAYERS: usize = 8;
const MAX_LENGTH: usize = 128;
const MAX_WIDTH: usize = 128;
// 64 × ln(1 + (i + 0.5) / 32)
const LN: [i32; 32] = [1, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18, 20, 21, 23, 24, 25, 27, 28, 29, 30, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42, 43, 44];

// 行列の重みの持ち方。ファイルの 8 ビットのままか、16 ビットに広げた写し（結果は同じ）。
pub trait Weight: Copy + 'static {
    const NAME: &'static str;
    fn hold(weights: &'static [i8], arena: &mut Arena) -> &'static [Self];
    fn dot(w: &[Self], x: &[i16]) -> i32;
}

impl Weight for i8 {
    const NAME: &'static str = "w8";
    fn hold(weights: &'static [i8], _: &mut Arena) -> &'static [Self] {
        weights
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
    fn hold(weights: &'static [i8], arena: &mut Arena) -> &'static [Self] {
        let wide = arena.take::<i16>(weights.len());
        for (wide, &weight) in wide.iter_mut().zip(weights) {
            *wide = weight as i16;
        }
        wide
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
    pub fn node(&self) -> usize {
        2 * self.layers * self.kv + self.d + 19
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

// 行ごとに 8 ビットにした行列。(行と入力の積和 × 行の倍率) >> shift が出力になる。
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

pub struct Model<W: Weight> {
    pub shape: Shape,
    pub length: usize, // 一度に読ませられる文字数
    chars: &'static [u32], // 番号 2 からの文字
    order: &'static [u16], // chars の位置を、文字コードの順に並べたもの
    embed: &'static [i8],
    enter: (&'static [u16], u32), // 文字を読ませるときの、行ごとの倍率とずらす数
    leave: (&'static [u16], u32), // 次の文字を当てるときの、行ごとの倍率とずらす数
    position: &'static [i16],
    layers: [[Matrix<W>; 6]; MAX_LAYERS], // q k v o up down
    look: [(i64, u32); MAX_LAYERS],
    gain: (&'static [i16], u32),
    classes: Matrix<i8>,
}

impl<W: Weight> Model<W> {
    // lm.bin（tools/ime_lm_export.py の Packed.write）。data は 4 バイトの境界に置く。
    pub fn open(data: &'static [u8], arena: &mut Arena) -> Option<Self> {
        let mut reader = Reader { data, at: 0 };
        if reader.take::<u8>(4)? != b"KLM1" {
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
                let weights = reader.take::<i8>(rows.checked_mul(columns)?)?;
                model.layers[layer][index] = Matrix { weights: W::hold(weights, arena), scale: reader.take(rows)?, shift: shifts[index] as u32 };
            }
            model.look[layer] = (*look as i64, shifts[6] as u32);
        }
        model.gain.0 = reader.take(d)?;
        model.classes = Matrix { weights: reader.take(classes * d)?, scale: reader.take(classes)?, shift: shifts[3] as u32 };
        Some(model)
    }

    // 速さを測るための、重みが乱数のモデル。
    pub fn random(shape: Shape, arena: &mut Arena) -> Self {
        let Shape { layers, d, kv, hidden, classes, members, .. } = shape;
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut bytes = |count: usize, arena: &mut Arena| -> &'static [i8] {
            let values = arena.take::<i8>(count);
            for value in values.iter_mut() {
                *value = ((next() % 255) as i32 - 127) as i8;
            }
            values
        };
        fn fill(count: usize, value: u16, arena: &mut Arena) -> &'static [u16] {
            let values = arena.take::<u16>(count);
            values.fill(value);
            values
        }
        let size = classes * members;
        let length = MAX_LENGTH;
        let embed = bytes(size * d, arena);
        let position = arena.take::<i16>(length * d);
        for (index, value) in position.iter_mut().enumerate() {
            *value = ((index * 37 + index / d * 11) % 1024) as i16 - 512;
        }
        let gain = arena.take::<i16>(d);
        gain.fill(13107);
        let mut model = Self {
            shape,
            length,
            chars: &[],
            order: &[],
            embed,
            enter: (fill(size, 14336, arena), 10),
            leave: (fill(size, 19300, arena), 22),
            position,
            layers: [[Matrix::EMPTY; 6]; MAX_LAYERS],
            look: [(2100, 22); MAX_LAYERS],
            gain: (gain, 16),
            classes: Matrix { weights: bytes(classes * d, arena), scale: fill(classes, 19300, arena), shift: 22 },
        };
        for layer in 0..layers {
            for (index, (rows, columns)) in [(d, d), (kv, d), (kv, d), (d, d), (hidden, d), (d, hidden)].into_iter().enumerate() {
                let weights = bytes(rows * columns, arena);
                model.layers[layer][index] = Matrix { weights: W::hold(weights, arena), scale: fill(rows, 16384, arena), shift: 24 };
            }
        }
        model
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

pub struct Engine<W: Weight> {
    pub model: Model<W>,
    exp: [u16; 256],
    // 読ませた文字の木。0 番が根
    pub len: usize,
    parent: &'static mut [u16],
    depth: &'static mut [u16],
    ch: &'static mut [u16],
    first: &'static mut [u16],
    next: &'static mut [u16],
    ready: &'static mut [u8],
    pub score: &'static mut [i32], // 親のあとにこの文字が続く確からしさの対数（1/64 単位）
    keys: &'static mut [i8],
    values: &'static mut [i8],
    last: &'static mut [i8],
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

impl<W: Weight> Engine<W> {
    pub fn new(model: Model<W>, nodes: usize, arena: &mut Arena) -> Self {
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
            parent: arena.take(nodes),
            depth: arena.take(nodes),
            ch: arena.take(nodes),
            first: arena.take(nodes),
            next: arena.take(nodes),
            ready: arena.take(nodes),
            score: arena.take(nodes),
            keys: arena.take(nodes * shape.layers * shape.kv),
            values: arena.take(nodes * shape.layers * shape.kv),
            last: arena.take(nodes * shape.d),
            queue: arena.take(nodes),
            head: 0,
            tail: 0,
            layer: 0,
            stage: 0,
            x: arena.take(shape.d),
            n: arena.take(shape.d),
            q: arena.take(shape.d),
            mixed: arena.take(shape.d),
            h: arena.take(shape.hidden),
            wide: arena.take(shape.d),
            logits: arena.take(shape.classes.max(shape.members)),
            path: [0; MAX_LENGTH],
            looks: [0; MAX_LENGTH],
            steps: 0,
        };
        engine.start(0);
        engine
    }

    // 木を根から作り直す。first は最初の文字（文脈がなければ、改行の 0）。
    pub fn start(&mut self, first: u16) {
        self.len = 1;
        (self.parent[0], self.depth[0], self.ch[0], self.ready[0]) = (NONE, 0, first, 0);
        (self.first[0], self.next[0]) = (NONE, NONE);
        self.queue[0] = 0;
        (self.head, self.tail) = (0, 1);
        (self.layer, self.stage) = (0, 0);
    }

    // 木を、先頭の count 個（一本の鎖になっている文脈）だけにする。
    pub fn keep(&mut self, count: usize) {
        self.len = count;
        (self.head, self.tail) = (0, 0);
        (self.first[count - 1], self.next[count - 1]) = (NONE, NONE);
        (self.layer, self.stage) = (0, 0);
    }

    // parent のあとに、もう一文字読ませられるか。
    pub fn room(&self, parent: u16) -> bool {
        self.len < self.parent.len() && (self.depth[parent as usize] as usize + 1) < self.model.length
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

    // parent のあとに ch を読ませる（room が true のとき）。計算は run がする。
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

    // parent（計算の済んだ文字）のあとに ch が続く確からしさの対数（1/64 単位）。
    pub fn follow(&mut self, parent: u16, ch: u16) -> i32 {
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
                if self.parent[node] != NONE {
                    self.score[node] = self.follow(self.parent[node], self.ch[node]);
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
        self.last[..self.len * self.model.shape.d].iter().map(|&v| v as i64).sum::<i64>()
            + self.score[1..self.len].iter().map(|&v| v as i64).sum::<i64>()
    }
}
