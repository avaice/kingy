// AML: ACPI の表（DSDT・SSDT）に入っている、機器を調べたり動かしたりする手順のバイトコード。
// 表を読んで名前の木を作り、メソッドを実行する。ヒープは使わず、渡された決まった大きさの表に置く

pub const SYSTEM_MEMORY: u8 = 0;
pub const SYSTEM_IO: u8 = 1;
pub const PCI_CONFIG: u8 = 2;
pub const EMBEDDED_CONTROL: u8 = 3;

// 番地の空間の読み書きなど、機械に触る部分
pub trait Host {
    // width はバイト数（1・2・4・8）。PCI_CONFIG の番地は bus << 20 | device << 15 | function << 12 | offset
    fn read(&mut self, space: u8, addr: u64, width: u8) -> Option<u64>;
    fn write(&mut self, space: u8, addr: u64, width: u8, value: u64) -> Option<()>;
    fn sleep(&mut self, ms: u64);
    fn stall(&mut self, us: u64);
    fn timer(&mut self) -> u64; // 100ns 単位
}

// 実行できなかった理由
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Broken, // 表が壊れている
    Full,   // 名前や値を置く場所が足りない
    Calls,  // メソッドの呼び出しが深すぎる
    Deep,   // 式と命令の入れ子が深すぎる
    Type,   // 値の型が合わない（値のないものを使った、など）
    Name,   // 名前が見つからない
    Io,     // 番地の空間を読み書きできない
    Range,  // 0 で割った、範囲の外を指した
    Time,   // While が終わらない（LOOP_TIME か MAX_LOOPS を超えた）
    Op,     // 知らない命令
}

impl Error {
    pub fn text(self) -> &'static [u8] {
        match self {
            Error::Broken => b"broken",
            Error::Full => b"full",
            Error::Calls => b"too many calls",
            Error::Deep => b"too deep",
            Error::Type => b"type",
            Error::Name => b"no name",
            Error::Io => b"io",
            Error::Range => b"range",
            Error::Time => b"loop timeout",
            Error::Op => b"unknown op",
        }
    }
}

// 失敗した命令（いちばん内側のもの）
#[derive(Clone, Copy, Debug)]
pub struct Trace {
    pub at: usize,   // 命令の先頭の番地（表の中）
    pub op: u16,     // 命令（0x5Bxx は拡張命令）
    pub method: u16, // 実行していたメソッド。表を読み込んでいたときは NONE
}

type Res<T> = Result<T, Error>;
use Error::Broken as BROKEN;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    start: u32,
    len: u32,
}

impl Span {
    fn range(self) -> core::ops::Range<usize> {
        self.start as usize..(self.start + self.len) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    None,
    Int(u64),
    Str(Span), // 終わりの 0 は持たない
    Buf(Span),
    Pkg(Span), // 要素は vals に並ぶ
    Node(u16), // 名前のついたもの（RefOf の結果や、パッケージの中の名前）
    Slot(u32), // パッケージの要素（Index の結果）
    Byte(u32), // バッファの 1 バイト（Index の結果）
    Var(u16),  // ArgX・LocalX（RefOf の結果。vars の位置）
}

pub type Code = &'static [u8];

#[derive(Clone, Copy)]
pub enum FieldKind {
    Plain(u16),           // OperationRegion
    Index(u16, u16),      // 番号を書くフィールド、値を読み書きするフィールド
    Bank(u16, u16, u64),  // OperationRegion、バンクを選ぶフィールド、その値
}

#[derive(Clone, Copy)]
pub enum Obj {
    Scope,
    Device, // Device・Processor・PowerResource・ThermalZone
    Method { code: Code, args: u8 },
    Osi,
    Data(Value),
    Lazy(Code), // まだ作っていない Name の値（初めて読むときに作る）
    // args は、位置（と長さ）の式のまだ求めていないもの（初めて使うときに求める）
    Region { space: u8, base: u64, args: Option<Code> },
    Field { kind: FieldKind, bit: u32, len: u32, flags: u8 },
    BufField { buf: Span, bit: u32, len: u32 },
    Mutex,
    Event,
    Alias(u16),
}

#[derive(Clone, Copy)]
pub struct Node {
    pub name: [u8; 4],
    pub parent: u16,
    child: u16,
    next: u16,
    pub obj: Obj,
}

impl Node {
    pub const EMPTY: Node = Node { name: [0; 4], parent: NONE, child: NONE, next: NONE, obj: Obj::Scope };
}

pub const ROOT: u16 = 0;
pub const NONE: u16 = u16::MAX;
const MAX_DEPTH: u8 = 32; // メソッドの呼び出しの深さ
const MAX_NEST: u16 = 256; // 式と命令の入れ子の深さ。呼び出しをまたいで数える（1 段 1KB 弱。mod.rs の STACK_PAGES に収まるように）
const MAX_LOOPS: u32 = 0xFFFF;
const LOOP_TIME: u64 = 30 * 10_000_000; // 1 つの While にかけてよい時間（100ns 単位で 30 秒）。機器が応えないときに抜ける
// 1 つの呼び出しの ArgX（7 個）と LocalX（8 個）。呼び出しの深さごとに vars に並ぶ。最後の段は、メソッドの外で使う
const VARS: usize = 15;
const SCRATCH: usize = MAX_DEPTH as usize + 1;

struct Frame {
    code: Code,
    pos: usize,
    scope: u16,
    method: u16,
    vars: usize, // vars の中の、この呼び出しの ArgX の先頭
}

impl Frame {
    // メソッドの外（表の読み込み、Name の値、OperationRegion の位置）
    fn outside(code: Code, scope: u16) -> Frame {
        Frame { code, pos: 0, scope, method: NONE, vars: SCRATCH * VARS }
    }

    fn arg(&self, i: usize) -> usize {
        self.vars + i
    }

    fn local(&self, i: usize) -> usize {
        self.vars + 7 + i
    }
}

enum Flow {
    Next,
    Return(Value),
    Break,
    Continue,
}

enum Target {
    None,
    Local(usize), // vars の位置
    Arg(usize),
    Node(u16),
    Ref(Value),
}

// 名前（\ や ^ と、4 文字ずつの区切り）
struct Name {
    root: bool,
    up: u8,
    segs: &'static [u8],
}

pub struct Aml<H: Host> {
    pub host: H,
    nodes: &'static mut [Node],
    count: usize,
    fixed: usize, // ここから後ろの名前は、メソッドの中で作られたもの
    bytes: &'static mut [u8],
    vals: &'static mut [Value],
    // 表の前半は残すもの（名前の値）、後半は 1 回の実行の間だけ使うもの
    keep_bytes: usize,
    keep_vals: usize,
    temp_bytes: usize,
    temp_vals: usize,
    ones: u64, // 整数の幅。DSDT の版が 2 より前なら 32bit
    depth: u8,
    nest: u16,
    in_pci: bool, // ルートブリッジの _BBN を求めている
    vars: [Value; VARS * (SCRATCH + 1)],
    pub trace: Option<Trace>,
    // 表を読み込むときに飛ばした定義（最初のいくつか）と、その数
    pub skipped: [Option<(Error, Trace)>; 4],
    pub skip_count: usize,
}

fn is_name_start(b: u8) -> bool {
    matches!(b, b'A'..=b'Z' | b'_' | b'\\' | b'^' | 0x2E | 0x2F)
}

fn byte(f: &mut Frame) -> Res<u8> {
    let b = *f.code.get(f.pos).ok_or(BROKEN)?;
    f.pos += 1;
    Ok(b)
}

fn peek(f: &Frame, at: usize) -> u8 {
    f.code.get(f.pos + at).copied().unwrap_or(0)
}

fn number(f: &mut Frame, size: usize) -> Res<u64> {
    let mut value = 0;
    for i in 0..size {
        value |= (byte(f)? as u64) << (8 * i);
    }
    Ok(value)
}

// PkgLength が表す長さ
fn pkg_len(f: &mut Frame) -> Res<usize> {
    let lead = byte(f)?;
    let extra = lead >> 6;
    let mut len = if extra == 0 { (lead & 0x3F) as usize } else { (lead & 0x0F) as usize };
    for i in 0..extra as usize {
        len |= (byte(f)? as usize) << (4 + 8 * i);
    }
    Ok(len)
}

// PkgLength が表す、この要素の終わりの位置
fn pkg_end(f: &mut Frame) -> Res<usize> {
    let start = f.pos;
    let end = start + pkg_len(f)?;
    if end > f.code.len() {
        return Err(BROKEN);
    }
    Ok(end)
}

fn name(f: &mut Frame) -> Res<Name> {
    let mut name = Name { root: false, up: 0, segs: &[] };
    if peek(f, 0) == b'\\' {
        name.root = true;
        f.pos += 1;
    }
    while peek(f, 0) == b'^' {
        name.up += 1;
        f.pos += 1;
    }
    let count = match peek(f, 0) {
        0x00 => {
            f.pos += 1;
            0
        }
        0x2E => {
            f.pos += 1;
            2
        }
        0x2F => {
            f.pos += 1;
            byte(f)? as usize
        }
        _ => 1,
    };
    let end = f.pos + 4 * count;
    name.segs = f.code.get(f.pos..end).ok_or(BROKEN)?;
    f.pos = end;
    Ok(name)
}

fn seg(name: &[u8]) -> [u8; 4] {
    [name[0], name[1], name[2], name[3]]
}

// "PNP0C0A" を、_HID の整数の形（EISA ID）にする
pub fn eisa_id(id: &[u8; 7]) -> u64 {
    let letter = |c: u8| ((c - 0x40) & 0x1F) as u32;
    let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0);
    let vendor = letter(id[0]) << 10 | letter(id[1]) << 5 | letter(id[2]);
    let product = id[3..].iter().fold(0, |acc, &c| acc << 4 | hex(c));
    (vendor << 16 | product).swap_bytes() as u64
}

impl<H: Host> Aml<H> {
    pub fn new(host: H, nodes: &'static mut [Node], bytes: &'static mut [u8], vals: &'static mut [Value]) -> Self {
        let (keep_bytes, keep_vals) = (bytes.len() / 2, vals.len() / 2);
        let mut aml = Aml {
            host,
            nodes,
            count: 0,
            fixed: 0,
            bytes,
            vals,
            keep_bytes: 0,
            keep_vals: 0,
            temp_bytes: keep_bytes,
            temp_vals: keep_vals,
            ones: u64::MAX,
            depth: 0,
            nest: 0,
            in_pci: false,
            vars: [Value::None; VARS * (SCRATCH + 1)],
            trace: None,
            skipped: [None; 4],
            skip_count: 0,
        };
        aml.nodes[0] = Node { name: *b"\\___", parent: NONE, child: NONE, next: NONE, obj: Obj::Scope };
        aml.count = 1;
        for name in [b"_GPE", b"_PR_", b"_SB_", b"_SI_", b"_TZ_"] {
            let _ = aml.add(ROOT, *name, Obj::Scope);
        }
        let _ = aml.add(ROOT, *b"_GL_", Obj::Mutex);
        let _ = aml.add(ROOT, *b"_OSI", Obj::Osi);
        let _ = aml.add(ROOT, *b"_REV", Obj::Data(Value::Int(2)));
        if let Ok(os) = aml.string(b"Microsoft Windows NT", true) {
            let _ = aml.add(ROOT, *b"_OS_", Obj::Data(os));
        }
        aml.fixed = aml.count;
        aml
    }

    // 表（ヘッダーを含む）を読み込む。最初の表は DSDT
    pub fn load(&mut self, table: Code) -> Res<()> {
        if table.len() < 36 {
            return Err(BROKEN);
        }
        if &table[..4] == b"DSDT" && table[8] < 2 {
            self.ones = 0xFFFF_FFFF;
        }
        let mut f = Frame::outside(&table[36..], ROOT);
        self.trace = None;
        let result = self.block(&mut f, table.len() - 36, true);
        self.fixed = self.count;
        self.reset();
        result.map(|_| ())
    }

    // 1 回の実行で使ったものを捨てる。結果の値も読めなくなる
    pub fn reset(&mut self) {
        self.temp_bytes = self.bytes.len() / 2;
        self.temp_vals = self.vals.len() / 2;
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn node(&self, n: u16) -> &Node {
        &self.nodes[n as usize]
    }

    pub fn is_device(&self, n: u16) -> bool {
        matches!(self.nodes[n as usize].obj, Obj::Device)
    }

    // scope の直下の name（親はたどらない）
    pub fn child(&self, scope: u16, name: [u8; 4]) -> Option<u16> {
        let mut c = self.nodes[scope as usize].child;
        while c != NONE {
            if self.nodes[c as usize].name == name {
                return Some(self.alias(c));
            }
            c = self.nodes[c as usize].next;
        }
        None
    }

    // scope の直下の name を求める。なければ None。失敗したら、その場所が trace に残る
    pub fn eval(&mut self, scope: u16, name: &[u8; 4], args: &[Value]) -> Option<Res<Value>> {
        self.trace = None;
        self.get(scope, name, args)
    }

    fn get(&mut self, scope: u16, name: &[u8; 4], args: &[Value]) -> Option<Res<Value>> {
        let node = self.child(scope, *name)?;
        Some(match self.nodes[node as usize].obj {
            Obj::Method { .. } => self.call(node, args),
            _ => self.read_node(node),
        })
    }

    // 名前の木で n を表す道すじ（\_SB_.PCI0 のように）。out に入るだけ書く
    pub fn path<'a>(&self, mut n: u16, out: &'a mut [u8]) -> &'a [u8] {
        let mut segs = [[0u8; 4]; 16];
        let mut count = 0;
        while n != ROOT && n != NONE && count < segs.len() {
            segs[count] = self.nodes[n as usize].name;
            count += 1;
            n = self.nodes[n as usize].parent;
        }
        let mut len = 0;
        let mut put = |b: u8| {
            if let Some(slot) = out.get_mut(len) {
                *slot = b;
                len += 1;
            }
        };
        put(b'\\');
        for (i, seg) in segs[..count].iter().rev().enumerate() {
            if i > 0 {
                put(b'.');
            }
            seg.iter().for_each(|&b| put(b));
        }
        &out[..len]
    }

    pub fn int(&mut self, v: Value) -> Res<u64> {
        self.to_int(v)
    }

    // パッケージの i 番目
    pub fn element(&mut self, pkg: Value, i: usize) -> Res<Value> {
        match self.resolve(pkg)? {
            Value::Pkg(s) if i < s.len as usize => self.resolve(self.vals[s.start as usize + i]),
            _ => Err(Error::Type),
        }
    }

    pub fn bytes(&self, v: Value) -> &[u8] {
        match v {
            Value::Str(s) | Value::Buf(s) => &self.bytes[s.range()],
            _ => &[],
        }
    }

    // --- 名前の木 ---

    fn alias(&self, mut n: u16) -> u16 {
        for _ in 0..8 {
            match self.nodes[n as usize].obj {
                Obj::Alias(to) => n = to,
                _ => break,
            }
        }
        n
    }

    fn add(&mut self, parent: u16, name: [u8; 4], obj: Obj) -> Res<u16> {
        if let Some(n) = self.child(parent, name) {
            // 同じ名前は上書きする。Scope で作られていたものは、子を残したまま中身を決める
            if !matches!(obj, Obj::Scope) {
                self.nodes[n as usize].obj = obj;
            }
            return Ok(n);
        }
        if self.count >= self.nodes.len() {
            return Err(Error::Full);
        }
        let n = self.count as u16;
        let next = self.nodes[parent as usize].child;
        self.nodes[n as usize] = Node { name, parent, child: NONE, next, obj };
        self.nodes[parent as usize].child = n;
        self.count += 1;
        Ok(n)
    }

    // メソッドの中で作られた名前を消す（作った逆の順に、親の先頭から外す）
    fn drop_nodes(&mut self, mark: usize) {
        while self.count > mark {
            self.count -= 1;
            let node = self.nodes[self.count];
            self.nodes[node.parent as usize].child = node.next;
        }
    }

    // 名前の最後の区切りより前（親）
    fn parent_of(&self, scope: u16, name: &Name) -> Option<u16> {
        let mut node = if name.root { ROOT } else { scope };
        for _ in 0..name.up {
            node = self.nodes[node as usize].parent;
            if node == NONE {
                return None;
            }
        }
        let segs = name.segs.len() / 4;
        for i in 0..segs.saturating_sub(1) {
            node = self.child(node, seg(&name.segs[4 * i..]))?;
        }
        Some(node)
    }

    fn lookup(&self, scope: u16, name: &Name) -> Option<u16> {
        if name.segs.is_empty() {
            return self.parent_of(scope, name);
        }
        let last = seg(&name.segs[name.segs.len() - 4..]);
        if !name.root && name.up == 0 && name.segs.len() == 4 {
            // 区切りが 1 つだけなら、見つかるまで親をたどる
            let mut node = scope;
            while node != NONE {
                if let Some(found) = self.child(node, last) {
                    return Some(found);
                }
                node = self.nodes[node as usize].parent;
            }
            return None;
        }
        self.child(self.parent_of(scope, name)?, last)
    }

    fn define(&mut self, scope: u16, name: &Name, obj: Obj) -> Res<u16> {
        if name.segs.is_empty() {
            return Err(BROKEN);
        }
        let parent = self.parent_of(scope, name).ok_or(Error::Name)?;
        self.add(parent, seg(&name.segs[name.segs.len() - 4..]), obj)
    }

    // --- 値を置く場所 ---

    fn alloc_bytes(&mut self, len: usize, keep: bool) -> Res<Span> {
        let (top, end) = if keep { (self.keep_bytes, self.bytes.len() / 2) } else { (self.temp_bytes, self.bytes.len()) };
        if top + len > end {
            return Err(Error::Full);
        }
        self.bytes[top..top + len].fill(0);
        if keep {
            self.keep_bytes += len;
        } else {
            self.temp_bytes += len;
        }
        Ok(Span { start: top as u32, len: len as u32 })
    }

    fn alloc_vals(&mut self, len: usize, keep: bool) -> Res<Span> {
        let (top, end) = if keep { (self.keep_vals, self.vals.len() / 2) } else { (self.temp_vals, self.vals.len()) };
        if top + len > end {
            return Err(Error::Full);
        }
        self.vals[top..top + len].fill(Value::None);
        if keep {
            self.keep_vals += len;
        } else {
            self.temp_vals += len;
        }
        Ok(Span { start: top as u32, len: len as u32 })
    }

    fn copy_bytes(&mut self, data: &[u8], keep: bool) -> Res<Span> {
        let span = self.alloc_bytes(data.len(), keep)?;
        self.bytes[span.range()].copy_from_slice(data);
        Ok(span)
    }

    fn string(&mut self, text: &[u8], keep: bool) -> Res<Value> {
        Ok(Value::Str(self.copy_bytes(text, keep)?))
    }

    // 後半（1 回の実行の間だけ）に置いたものを、前半に写す
    fn keep(&mut self, v: Value) -> Res<Value> {
        Ok(match v {
            Value::Str(s) if s.start as usize >= self.bytes.len() / 2 => Value::Str(self.keep_copy(s)?),
            Value::Buf(s) if s.start as usize >= self.bytes.len() / 2 => Value::Buf(self.keep_copy(s)?),
            Value::Pkg(s) if s.start as usize >= self.vals.len() / 2 => {
                let to = self.alloc_vals(s.len as usize, true)?;
                for i in 0..s.len {
                    let element = self.keep(self.vals[(s.start + i) as usize])?;
                    self.vals[(to.start + i) as usize] = element;
                }
                Value::Pkg(to)
            }
            Value::Slot(_) | Value::Byte(_) | Value::Var(_) => {
                let v = self.resolve(v)?;
                self.keep(v)?
            }
            _ => v,
        })
    }

    fn keep_copy(&mut self, s: Span) -> Res<Span> {
        let to = self.alloc_bytes(s.len as usize, true)?;
        self.bytes.copy_within(s.range(), to.start as usize);
        Ok(to)
    }

    // --- 実行 ---

    fn call(&mut self, node: u16, args: &[Value]) -> Res<Value> {
        let code = match self.nodes[node as usize].obj {
            Obj::Method { code, .. } => code,
            Obj::Osi => {
                let name = self.to_str(*args.first().ok_or(Error::Type)?)?;
                let name = &self.bytes[name.range()];
                let known = name.starts_with(b"Windows ") || matches!(name, b"Module Device" | b"Processor Device" | b"3.0 Thermal Model" | b"Extended Address Space Descriptor");
                return Ok(Value::Int(if known { self.ones } else { 0 }));
            }
            _ => return Err(Error::Type),
        };
        if self.depth >= MAX_DEPTH {
            return Err(Error::Calls);
        }
        let mark = self.count;
        self.depth += 1;
        let mut f = Frame { code, pos: 0, scope: node, method: node, vars: self.depth as usize * VARS };
        let vars = &mut self.vars[f.vars..f.vars + VARS];
        vars.fill(Value::None);
        vars[..args.len().min(7)].copy_from_slice(&args[..args.len().min(7)]);
        let flow = self.block(&mut f, code.len(), false);
        // この呼び出しの ArgX・LocalX を指す参照は、返す前に値にする
        let result = match flow {
            Ok(Flow::Return(v @ Value::Var(i))) if i as usize >= f.vars => self.resolve(v),
            Ok(Flow::Return(v)) => Ok(v),
            Ok(_) => Ok(Value::None),
            Err(e) => Err(e),
        };
        self.depth -= 1;
        self.drop_nodes(mark);
        result
    }

    // end までの命令を順に実行する。load なら、表を読み込むとき（名前を作るだけで、命令は実行しない）
    fn block(&mut self, f: &mut Frame, end: usize, load: bool) -> Res<Flow> {
        self.nested(|aml| aml.block_inner(f, end, load))
    }

    fn nested<T>(&mut self, inner: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.nest >= MAX_NEST {
            return Err(Error::Deep);
        }
        self.nest += 1;
        let result = inner(self);
        self.nest -= 1;
        result
    }

    fn block_inner(&mut self, f: &mut Frame, end: usize, load: bool) -> Res<Flow> {
        while f.pos < end {
            let flow = self.statement(f, load)?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    // 中身を持つ定義（Scope など）の中を読む。読み込みのときは、中で失敗しても次へ進む（失敗は skipped に残す）
    fn body(&mut self, f: &mut Frame, end: usize, scope: u16, load: bool) -> Res<()> {
        let outer = f.scope;
        f.scope = scope;
        let result = self.block(f, end, load);
        f.scope = outer;
        f.pos = end;
        match result {
            Err(e) if load => {
                if let (Some(slot), Some(trace)) = (self.skipped.get_mut(self.skip_count), self.trace) {
                    *slot = Some((e, trace));
                }
                self.skip_count += 1;
                self.trace = None;
                Ok(())
            }
            result => result.map(|_| ()),
        }
    }

    // 失敗した命令を trace に残す（いちばん内側のものだけ）
    fn mark(&mut self, f: &Frame, start: usize) {
        if self.trace.is_none() {
            let op = f.code.get(start).copied().unwrap_or(0);
            let op = if op == 0x5B { 0x5B00 | f.code.get(start + 1).copied().unwrap_or(0) as u16 } else { op as u16 };
            self.trace = Some(Trace { at: f.code.as_ptr() as usize + start, op, method: f.method });
        }
    }

    fn statement(&mut self, f: &mut Frame, load: bool) -> Res<Flow> {
        let start = f.pos;
        let result = self.statement_inner(f, load);
        if result.is_err() {
            self.mark(f, start);
        }
        result
    }

    fn statement_inner(&mut self, f: &mut Frame, load: bool) -> Res<Flow> {
        let start = f.pos;
        let op = byte(f)?;
        let ext = if op == 0x5B { byte(f)? } else { 0 };
        match (op, ext) {
            (0x10, _) => {
                // Scope
                let end = pkg_end(f)?;
                let name = name(f)?;
                match self.lookup(f.scope, &name) {
                    Some(scope) => self.body(f, end, scope, load)?,
                    None if load => f.pos = end,
                    None => return Err(Error::Name),
                }
            }
            (0x5B, 0x82 | 0x83 | 0x84 | 0x85) => {
                // Device・Processor・PowerResource・ThermalZone
                let end = pkg_end(f)?;
                let name = name(f)?;
                f.pos += match ext {
                    0x83 => 6,
                    0x84 => 3,
                    _ => 0,
                };
                let node = self.define(f.scope, &name, Obj::Device)?;
                self.body(f, end, node, load)?;
            }
            (0x14, _) => {
                // Method
                let end = pkg_end(f)?;
                let name = name(f)?;
                let flags = byte(f)?;
                let code = f.code.get(f.pos..end).ok_or(BROKEN)?;
                self.define(f.scope, &name, Obj::Method { code, args: flags & 7 })?;
                f.pos = end;
            }
            (0x08, _) => {
                // Name
                let name = name(f)?;
                let obj = if load {
                    let code = &f.code[f.pos..];
                    self.term(f, false)?;
                    Obj::Lazy(code)
                } else {
                    Obj::Data(self.term(f, true)?)
                };
                self.define(f.scope, &name, obj)?;
            }
            (0x06, _) => {
                // Alias
                let from = name(f)?;
                let to = name(f)?;
                if let Some(node) = self.lookup(f.scope, &from) {
                    self.define(f.scope, &to, Obj::Alias(node))?;
                }
            }
            (0x15, _) => {
                // External
                name(f)?;
                f.pos += 2;
            }
            (0x5B, 0x01) => {
                // Mutex
                let name = name(f)?;
                f.pos += 1;
                self.define(f.scope, &name, Obj::Mutex)?;
            }
            (0x5B, 0x02) => {
                let name = name(f)?;
                self.define(f.scope, &name, Obj::Event)?;
            }
            (0x5B, 0x80) => {
                // OperationRegion。読み込みのときは位置と長さを求めず、式の場所を覚えておく
                let name = name(f)?;
                let space = byte(f)?;
                let args = &f.code[f.pos..];
                let (mut base, mut later) = (0, Some(args));
                if load {
                    self.term(f, false)?;
                    self.term(f, false)?;
                } else {
                    let b = self.term(f, true)?;
                    self.term(f, true)?;
                    (base, later) = (self.to_int(b)?, None);
                    if space == PCI_CONFIG {
                        base += self.pci_address(f.scope)?;
                    }
                }
                self.define(f.scope, &name, Obj::Region { space, base, args: later })?;
            }
            (0x5B, 0x81 | 0x86 | 0x87) => {
                // Field・IndexField・BankField
                let end = pkg_end(f)?;
                let first = name(f)?;
                let first = self.lookup(f.scope, &first).unwrap_or(NONE);
                let kind = match ext {
                    0x81 => FieldKind::Plain(first),
                    0x86 => {
                        let data = name(f)?;
                        FieldKind::Index(first, self.lookup(f.scope, &data).unwrap_or(NONE))
                    }
                    _ => {
                        let bank = name(f)?;
                        let bank = self.lookup(f.scope, &bank).unwrap_or(NONE);
                        let value = self.term(f, true)?;
                        FieldKind::Bank(first, bank, self.to_int(value)?)
                    }
                };
                let flags = byte(f)?;
                self.fields(f, end, kind, flags)?;
                f.pos = end;
            }
            (0xA0, _) => {
                // If・Else
                let end = pkg_end(f)?;
                let run = if load {
                    false
                } else {
                    let predicate = self.term(f, true)?;
                    self.to_int(predicate)? != 0
                };
                let flow = if run { self.block(f, end, false)? } else { Flow::Next };
                f.pos = end;
                if peek(f, 0) == 0xA1 {
                    f.pos += 1;
                    let end = pkg_end(f)?;
                    if !run && !load {
                        let flow = self.block(f, end, false)?;
                        f.pos = end;
                        return Ok(flow);
                    }
                    f.pos = end;
                }
                return Ok(flow);
            }
            (0xA1, _) => {
                // If のない Else
                f.pos = pkg_end(f)?;
            }
            (0xA2, _) => {
                // While
                let end = pkg_end(f)?;
                let top = f.pos;
                let mut loops = 0;
                let deadline = if load { 0 } else { self.host.timer() + LOOP_TIME };
                while !load {
                    f.pos = top;
                    let predicate = self.term(f, true)?;
                    if self.to_int(predicate)? == 0 {
                        break;
                    }
                    loops += 1;
                    if loops > MAX_LOOPS || self.host.timer() > deadline {
                        return Err(Error::Time);
                    }
                    match self.block(f, end, false)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
                f.pos = end;
            }
            (0xA4, _) => {
                let value = self.term(f, !load)?;
                if !load {
                    return Ok(Flow::Return(value));
                }
            }
            (0xA5, _) if !load => return Ok(Flow::Break),
            (0x9F, _) if !load => return Ok(Flow::Continue),
            (0xA3 | 0xA5 | 0x9F | 0xCC, _) => {}
            _ => {
                f.pos = start;
                self.term(f, !load)?;
            }
        }
        Ok(Flow::Next)
    }

    fn fields(&mut self, f: &mut Frame, end: usize, kind: FieldKind, mut flags: u8) -> Res<()> {
        let mut bit = 0u32;
        while f.pos < end {
            match peek(f, 0) {
                0x00 => {
                    f.pos += 1;
                    bit += pkg_len(f)? as u32;
                }
                0x01 => {
                    f.pos += 1;
                    flags = (flags & !0x0F) | (byte(f)? & 0x0F);
                    f.pos += 1;
                }
                0x03 => {
                    f.pos += 1;
                    flags = (flags & !0x0F) | (byte(f)? & 0x0F);
                    f.pos += 2;
                }
                0x02 => {
                    f.pos += 1;
                    self.term(f, false)?;
                }
                _ => {
                    let name = seg(f.code.get(f.pos..f.pos + 4).ok_or(BROKEN)?);
                    f.pos += 4;
                    let len = pkg_len(f)? as u32;
                    self.add(f.scope, name, Obj::Field { kind, bit, len, flags })?;
                    bit += len;
                }
            }
        }
        Ok(())
    }

    fn target(&mut self, f: &mut Frame, run: bool) -> Res<Target> {
        let b = peek(f, 0);
        Ok(match b {
            0x00 => {
                f.pos += 1;
                Target::None
            }
            0x60..=0x67 => {
                f.pos += 1;
                Target::Local(f.local((b - 0x60) as usize))
            }
            0x68..=0x6E => {
                f.pos += 1;
                Target::Arg(f.arg((b - 0x68) as usize))
            }
            0x5B if peek(f, 1) == 0x31 => {
                f.pos += 2;
                Target::None // Debug
            }
            _ if is_name_start(b) => {
                let name = name(f)?;
                if !run {
                    return Ok(Target::None);
                }
                Target::Node(self.lookup(f.scope, &name).ok_or(Error::Name)?)
            }
            _ => Target::Ref(self.term(f, run)?),
        })
    }

    // RefOf の結果。ArgX にすでに参照が入っていれば、その参照
    fn reference(&self, t: Target) -> Value {
        match t {
            Target::Node(n) => Value::Node(n),
            Target::Ref(v) => v,
            Target::Arg(i) if matches!(self.vars[i], Value::Node(_) | Value::Slot(_) | Value::Byte(_) | Value::Var(_)) => self.vars[i],
            Target::Local(i) | Target::Arg(i) => Value::Var(i as u16),
            Target::None => Value::None,
        }
    }

    fn read_target(&mut self, t: &Target) -> Res<Value> {
        match *t {
            Target::None => Ok(Value::None),
            Target::Local(i) | Target::Arg(i) => self.resolve(self.vars[i]),
            Target::Node(n) => self.read_node(n),
            Target::Ref(v) => self.resolve(v),
        }
    }

    // LocalX には、そのまま置く。ArgX が参照（RefOf の結果）なら、その先に書く
    fn store(&mut self, t: Target, v: Value) -> Res<()> {
        match t {
            Target::None => Ok(()),
            Target::Local(i) => {
                self.vars[i] = self.own(v, i)?;
                Ok(())
            }
            Target::Arg(i) => match self.vars[i] {
                r @ (Value::Node(_) | Value::Slot(_) | Value::Byte(_) | Value::Var(_)) => self.store_ref(r, v),
                _ => {
                    self.vars[i] = self.own(v, i)?;
                    Ok(())
                }
            },
            Target::Node(n) => self.store_node(n, v),
            Target::Ref(r) => self.store_ref(r, v),
        }
    }

    // vars の i 番目に置く値。そこより内側の呼び出しの ArgX・LocalX を指す参照は、値にする（呼び出しが終わると消えるので）
    fn own(&mut self, v: Value, i: usize) -> Res<Value> {
        match v {
            Value::Var(to) if to as usize / VARS > i / VARS => self.resolve(v),
            _ => Ok(v),
        }
    }

    fn store_ref(&mut self, r: Value, v: Value) -> Res<()> {
        match r {
            Value::Node(n) => self.store_node(n, v),
            Value::Var(i) => {
                let v = match v {
                    Value::Slot(_) | Value::Byte(_) => self.resolve(v)?,
                    _ => self.own(v, i as usize)?,
                };
                self.vars[i as usize] = v;
                Ok(())
            }
            Value::Slot(i) => {
                let v = match v {
                    Value::Slot(_) | Value::Byte(_) | Value::Var(_) => self.resolve(v)?,
                    _ => v,
                };
                let v = if (i as usize) < self.vals.len() / 2 { self.keep(v)? } else { v };
                self.vals[i as usize] = v;
                Ok(())
            }
            Value::Byte(i) => {
                self.bytes[i as usize] = self.to_int(v)? as u8;
                Ok(())
            }
            _ => Err(Error::Type),
        }
    }

    // 読み込みのときに後回しにした Name の値を作る
    fn materialize(&mut self, n: u16) -> Res<()> {
        if let Obj::Lazy(code) = self.nodes[n as usize].obj {
            let mut f = Frame::outside(code, self.nodes[n as usize].parent);
            let value = self.term(&mut f, true)?;
            let value = self.keep(value)?;
            self.nodes[n as usize].obj = Obj::Data(value);
        }
        Ok(())
    }

    // 名前に書く。もとの値の型に合わせて変換する
    fn store_node(&mut self, n: u16, v: Value) -> Res<()> {
        self.materialize(n)?;
        match self.nodes[n as usize].obj {
            Obj::Data(old) => {
                let v = match v {
                    Value::Slot(_) | Value::Byte(_) | Value::Var(_) => self.resolve(v)?,
                    _ => v,
                };
                let keep = (n as usize) < self.fixed;
                let new = match old {
                    Value::Int(_) => Value::Int(self.to_int(v)?),
                    Value::Buf(to) => {
                        let from = self.to_buf(v)?;
                        let len = from.len.min(to.len) as usize;
                        self.bytes[to.range()].fill(0);
                        self.bytes.copy_within(from.start as usize..from.start as usize + len, to.start as usize);
                        old
                    }
                    Value::Str(to) => {
                        let from = self.to_str(v)?;
                        if from.len <= to.len {
                            self.bytes.copy_within(from.range(), to.start as usize);
                            Value::Str(Span { start: to.start, len: from.len })
                        } else if keep {
                            Value::Str(self.keep_copy(from)?)
                        } else {
                            Value::Str(from)
                        }
                    }
                    _ if keep => self.keep(v)?,
                    _ => v,
                };
                self.nodes[n as usize].obj = Obj::Data(new);
                Ok(())
            }
            Obj::Field { .. } | Obj::BufField { .. } => self.write_field(n, v),
            _ => Err(Error::Type),
        }
    }

    // 名前の値（引数のないメソッドは呼ぶ）
    fn read_node(&mut self, n: u16) -> Res<Value> {
        self.materialize(n)?;
        match self.nodes[n as usize].obj {
            Obj::Data(v) => Ok(v),
            Obj::Field { .. } | Obj::BufField { .. } => self.read_field(n),
            Obj::Method { args: 0, .. } => self.call(n, &[]),
            _ => Ok(Value::Node(n)),
        }
    }

    // 参照をたどって値にする
    fn resolve(&mut self, v: Value) -> Res<Value> {
        match v {
            Value::Var(i) => match self.vars[i as usize] {
                Value::Var(next) if next == i => Err(Error::Type),
                inner => self.nested(|aml| aml.resolve(inner)),
            },
            Value::Slot(i) => Ok(self.vals[i as usize]),
            Value::Byte(i) => Ok(Value::Int(self.bytes[i as usize] as u64)),
            Value::Node(n) => match self.nodes[n as usize].obj {
                Obj::Data(_) | Obj::Lazy(_) | Obj::Field { .. } | Obj::BufField { .. } => self.read_node(n),
                _ => Ok(v),
            },
            _ => Ok(v),
        }
    }

    // --- 変換 ---

    fn to_int(&mut self, v: Value) -> Res<u64> {
        Ok(match self.resolve(v)? {
            Value::Int(i) => i,
            Value::Buf(s) => {
                let width = if self.ones == u64::MAX { 8 } else { 4 };
                self.bytes[s.range()].iter().take(width).rev().fold(0, |acc, &b| acc << 8 | b as u64)
            }
            Value::Str(s) => {
                let text = &self.bytes[s.range()];
                let text = text.strip_prefix(b"0x").or_else(|| text.strip_prefix(b"0X")).unwrap_or(text);
                let mut value = 0u64;
                for &c in text {
                    let Some(digit) = (c as char).to_digit(16) else { break };
                    value = value << 4 | digit as u64;
                }
                value & self.ones
            }
            _ => return Err(Error::Type),
        })
    }

    fn int_bytes(&self, i: u64) -> ([u8; 8], usize) {
        (i.to_le_bytes(), if self.ones == u64::MAX { 8 } else { 4 })
    }

    fn to_buf(&mut self, v: Value) -> Res<Span> {
        match self.resolve(v)? {
            Value::Buf(s) => Ok(s),
            Value::Str(s) => {
                let to = self.alloc_bytes(s.len as usize + 1, false)?;
                self.bytes.copy_within(s.range(), to.start as usize);
                Ok(to)
            }
            Value::Int(i) => {
                let (data, len) = self.int_bytes(i);
                self.copy_bytes(&data[..len], false)
            }
            _ => Err(Error::Type),
        }
    }

    // 整数は 16 進の文字に、バッファは 0 の手前までを文字にする
    fn to_str(&mut self, v: Value) -> Res<Span> {
        match self.resolve(v)? {
            Value::Str(s) => Ok(s),
            Value::Buf(s) => {
                let len = self.bytes[s.range()].iter().position(|&b| b == 0).unwrap_or(s.len as usize);
                Ok(Span { start: s.start, len: len as u32 })
            }
            Value::Int(i) => self.hex(i),
            _ => Err(Error::Type),
        }
    }

    fn hex(&mut self, i: u64) -> Res<Span> {
        let digits = if self.ones == u64::MAX { 16 } else { 8 };
        let s = self.alloc_bytes(digits, false)?;
        for d in 0..digits {
            self.bytes[s.start as usize + d] = b"0123456789ABCDEF"[(i >> (4 * (digits - 1 - d)) & 0xF) as usize];
        }
        Ok(s)
    }

    fn decimal(&mut self, mut i: u64) -> Res<Span> {
        let mut text = [0u8; 20];
        let mut at = text.len();
        loop {
            at -= 1;
            text[at] = b'0' + (i % 10) as u8;
            i /= 10;
            if i == 0 {
                break;
            }
        }
        self.copy_bytes(&text[at..], false)
    }

    fn compare(&mut self, a: Value, b: Value) -> Res<core::cmp::Ordering> {
        Ok(match self.resolve(a)? {
            Value::Str(s) => {
                let other = self.to_str(b)?;
                self.bytes[s.range()].cmp(&self.bytes[other.range()])
            }
            Value::Buf(s) => {
                let other = self.to_buf(b)?;
                self.bytes[s.range()].cmp(&self.bytes[other.range()])
            }
            a => {
                let (a, b) = (self.to_int(a)?, self.to_int(b)?);
                a.cmp(&b)
            }
        })
    }

    fn concat(&mut self, a: Value, b: Value) -> Res<Value> {
        let a = self.resolve(a)?;
        let (first, second, string) = match a {
            Value::Str(s) => (s, self.to_str(b)?, true),
            Value::Buf(s) => (s, self.to_buf(b)?, false),
            _ => {
                let a = self.to_buf(a)?;
                let b = self.to_int(b)?;
                (a, self.to_buf(Value::Int(b))?, false)
            }
        };
        let to = self.alloc_bytes((first.len + second.len) as usize, false)?;
        self.bytes.copy_within(first.range(), to.start as usize);
        self.bytes.copy_within(second.range(), (to.start + first.len) as usize);
        Ok(if string { Value::Str(to) } else { Value::Buf(to) })
    }

    // --- フィールド ---

    // OperationRegion の空間・番地・長さ。初めて使うときに式を求める
    fn region(&mut self, r: u16) -> Res<(u8, u64)> {
        let Obj::Region { space, base, args } = self.nodes.get(r as usize).ok_or(Error::Name)?.obj else {
            return Err(Error::Name);
        };
        let Some(code) = args else { return Ok((space, base)) };
        let parent = self.nodes[r as usize].parent;
        let mut f = Frame::outside(code, parent);
        let base = self.term(&mut f, true)?;
        self.term(&mut f, true)?;
        let mut base = self.to_int(base)?;
        if space == PCI_CONFIG {
            base += self.pci_address(parent)?;
        }
        self.nodes[r as usize].obj = Obj::Region { space, base, args: None };
        Ok((space, base))
    }

    // 機器の _ADR（機器と機能の番号）を、設定空間の番地の形（バスを除く）にする
    fn pci_function(&mut self, node: u16) -> Res<u64> {
        let address = match self.get(node, b"_ADR", &[]) {
            Some(v) => self.to_int(v?)?,
            None => 0,
        };
        Ok((address >> 16 & 0x1F) << 15 | (address & 7) << 12)
    }

    // ルートブリッジ（PNP0A03・PNP0A08）か。_HID か _CID で見る
    fn is_root_bridge(&mut self, node: u16) -> bool {
        let ids = [eisa_id(b"PNP0A03"), eisa_id(b"PNP0A08")];
        [b"_HID", b"_CID"].into_iter().any(|name| match self.get(node, name, &[]) {
            Some(Ok(v)) => match self.resolve(v) {
                Ok(Value::Int(id)) => ids.contains(&id),
                Ok(v @ Value::Str(_)) => matches!(self.bytes(v), b"PNP0A03" | b"PNP0A08"),
                Ok(Value::Pkg(s)) => (0..s.len as usize).any(|i| matches!(self.element(Value::Pkg(s), i), Ok(Value::Int(id)) if ids.contains(&id))),
                _ => false,
            },
            _ => false,
        })
    }

    // PCI の設定空間の番地。バスの番号は、ルートブリッジの _BBN から始めて、途中の PCI ブリッジの二次バス番号をたどる
    fn pci_address(&mut self, mut node: u16) -> Res<u64> {
        while node != NONE && !self.is_device(node) {
            node = self.nodes[node as usize].parent;
        }
        if node == NONE {
            return Ok(0);
        }
        // node から上へ、ルートブリッジまでの機器
        let mut path = [NONE; 16];
        let mut count = 0;
        let mut n = node;
        let root = loop {
            if n == NONE || count == path.len() {
                break NONE;
            }
            if self.is_device(n) {
                if self.is_root_bridge(n) {
                    break n;
                }
                path[count] = n;
                count += 1;
            }
            n = self.nodes[n as usize].parent;
        };
        if root == node {
            count = 0;
        }
        // ルートブリッジの _BBN。設定空間を読むメソッドで、また番地を求めに来たら 0 とする
        let mut bus = 0;
        if root != NONE && !self.in_pci {
            self.in_pci = true;
            let value = self.get(root, b"_BBN", &[]).map(|v| v.and_then(|v| self.to_int(v)));
            self.in_pci = false;
            bus = value.unwrap_or(Ok(0))?;
        }
        // ルートブリッジの下から node の手前まで。ブリッジ（ヘッダーの種類が 1・2）なら、その先のバスへ進む
        for i in (1..count).rev() {
            let at = bus << 20 | self.pci_function(path[i])?;
            let header = self.host.read(PCI_CONFIG, at + 0x0E, 1).ok_or(Error::Io)?;
            if !matches!(header & 0x7F, 1 | 2) {
                break;
            }
            bus = self.host.read(PCI_CONFIG, at + 0x19, 1).ok_or(Error::Io)?;
        }
        Ok(bus << 20 | self.pci_function(node)?)
    }

    // 1 回で読み書きするバイト数
    fn unit(&self, kind: FieldKind, flags: u8, bit: u32, len: u32) -> u32 {
        if let FieldKind::Plain(r) | FieldKind::Bank(r, ..) = kind
            && let Some(Node { obj: Obj::Region { space: EMBEDDED_CONTROL, .. }, .. }) = self.nodes.get(r as usize)
        {
            return 1;
        }
        match flags & 0x0F {
            2 => 2,
            3 => 4,
            4 => 8,
            0 => [1, 2, 4].into_iter().find(|w| bit / (8 * w) == (bit + len.max(1) - 1) / (8 * w)).unwrap_or(1),
            _ => 1,
        }
    }

    fn unit_read(&mut self, kind: FieldKind, offset: u64, width: u32) -> Res<u64> {
        match kind {
            FieldKind::Plain(r) | FieldKind::Bank(r, ..) => {
                if let FieldKind::Bank(_, bank, value) = kind {
                    self.store_node(bank, Value::Int(value))?;
                }
                let (space, base) = self.region(r)?;
                self.host.read(space, base + offset, width as u8).ok_or(Error::Io)
            }
            FieldKind::Index(index, data) => {
                self.store_node(index, Value::Int(offset))?;
                let v = self.read_field(data)?;
                self.to_int(v)
            }
        }
    }

    fn unit_write(&mut self, kind: FieldKind, offset: u64, width: u32, value: u64) -> Res<()> {
        match kind {
            FieldKind::Plain(r) | FieldKind::Bank(r, ..) => {
                if let FieldKind::Bank(_, bank, value) = kind {
                    self.store_node(bank, Value::Int(value))?;
                }
                let (space, base) = self.region(r)?;
                self.host.write(space, base + offset, width as u8, value).ok_or(Error::Io)
            }
            FieldKind::Index(index, data) => {
                self.store_node(index, Value::Int(offset))?;
                self.store_node(data, Value::Int(value))
            }
        }
    }

    fn field_len(&self, n: u16) -> u32 {
        match self.nodes[n as usize].obj {
            Obj::Field { len, .. } | Obj::BufField { len, .. } => len,
            _ => 0,
        }
    }

    // 長さが整数に入れば整数、入らなければバッファ
    fn read_field(&mut self, n: u16) -> Res<Value> {
        let len = self.field_len(n);
        let wide = len as u64 > self.ones.count_ones() as u64;
        let out = if wide { Some(self.alloc_bytes(len.div_ceil(8) as usize, false)?) } else { None };
        let mut value = 0u64;
        let mut put = |aml: &mut Self, i: u32, bit: bool| match out {
            Some(s) => aml.bytes[(s.start + i / 8) as usize] |= (bit as u8) << (i % 8),
            None => value |= (bit as u64) << i,
        };
        match self.nodes[n as usize].obj {
            Obj::BufField { buf, bit, len } => {
                for i in 0..len {
                    let at = bit + i;
                    let b = self.bytes.get((buf.start + at / 8) as usize).filter(|_| at / 8 < buf.len).ok_or(Error::Range)?;
                    put(self, i, b >> (at % 8) & 1 != 0);
                }
            }
            Obj::Field { kind, bit, len, flags } => {
                let width = self.unit(kind, flags, bit, len);
                let bits = 8 * width;
                let mut i = 0;
                while i < len {
                    let at = bit + i;
                    let unit = at / bits;
                    let raw = self.unit_read(kind, (unit * width) as u64, width)?;
                    while i < len && (bit + i) / bits == unit {
                        put(self, i, raw >> ((bit + i) % bits) & 1 != 0);
                        i += 1;
                    }
                }
            }
            _ => return Err(Error::Type),
        }
        Ok(match out {
            Some(s) => Value::Buf(s),
            None => Value::Int(value),
        })
    }

    fn write_field(&mut self, n: u16, v: Value) -> Res<()> {
        let source = match self.resolve(v)? {
            Value::Int(i) => {
                let (data, len) = self.int_bytes(i);
                self.copy_bytes(&data[..len], false)?
            }
            other => self.to_buf(other)?,
        };
        let get = |aml: &Self, i: u32| i / 8 < source.len && aml.bytes[(source.start + i / 8) as usize] >> (i % 8) & 1 != 0;
        match self.nodes[n as usize].obj {
            Obj::BufField { buf, bit, len } => {
                for i in 0..len {
                    let at = bit + i;
                    if at / 8 >= buf.len {
                        return Err(Error::Range);
                    }
                    let set = get(self, i);
                    let b = &mut self.bytes[(buf.start + at / 8) as usize];
                    *b = (*b & !(1 << (at % 8))) | (set as u8) << (at % 8);
                }
            }
            Obj::Field { kind, bit, len, flags } => {
                let width = self.unit(kind, flags, bit, len);
                let bits = 8 * width;
                let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                let mut i = 0;
                while i < len {
                    let unit = (bit + i) / bits;
                    let from = (bit + i) % bits;
                    let count = (bits - from).min(len - i);
                    let covered = if count == 64 { u64::MAX } else { ((1u64 << count) - 1) << from };
                    let mut raw = match flags >> 5 & 3 {
                        _ if covered == mask => 0,
                        1 => mask,
                        2 => 0,
                        _ => self.unit_read(kind, (unit * width) as u64, width)?,
                    };
                    for k in 0..count {
                        raw &= !(1u64 << (from + k));
                        raw |= (get(self, i + k) as u64) << (from + k);
                    }
                    self.unit_write(kind, (unit * width) as u64, width, raw)?;
                    i += count;
                }
            }
            _ => return Err(Error::Type),
        }
        Ok(())
    }

    // --- 式 ---

    fn int_term(&mut self, f: &mut Frame, run: bool) -> Res<u64> {
        let v = self.term(f, run)?;
        if run { self.to_int(v) } else { Ok(0) }
    }

    // 結果を target に書いて、結果を返す
    fn finish(&mut self, f: &mut Frame, run: bool, result: Value) -> Res<Value> {
        let t = self.target(f, run)?;
        if run {
            self.store(t, result)?;
        }
        Ok(result)
    }

    // 式を 1 つ読んで値を求める。run が false なら、読み飛ばすだけ
    fn term(&mut self, f: &mut Frame, run: bool) -> Res<Value> {
        let start = f.pos;
        let result = self.nested(|aml| aml.term_inner(f, run));
        if result.is_err() {
            self.mark(f, start);
        }
        result
    }

    fn term_inner(&mut self, f: &mut Frame, run: bool) -> Res<Value> {
        let op = byte(f)?;
        let int = |v: u64| Ok(Value::Int(v));
        match op {
            0x00 => int(0),
            0x01 => int(1),
            0xFF => int(self.ones),
            0x0A => int(number(f, 1)?),
            0x0B => int(number(f, 2)?),
            0x0C => int(number(f, 4)?),
            0x0E => int(number(f, 8)? & self.ones),
            0x0D => {
                let len = f.code[f.pos..].iter().position(|&b| b == 0).ok_or(BROKEN)?;
                let text = &f.code[f.pos..f.pos + len];
                f.pos += len + 1;
                if run { self.string(text, false) } else { Ok(Value::None) }
            }
            0x11 => {
                // Buffer
                let end = pkg_end(f)?;
                let size = self.int_term(f, run)? as usize;
                let init = f.code.get(f.pos..end).ok_or(BROKEN)?;
                f.pos = end;
                if !run {
                    return Ok(Value::None);
                }
                let s = self.alloc_bytes(size.max(init.len()), false)?;
                self.bytes[s.start as usize..s.start as usize + init.len()].copy_from_slice(init);
                Ok(Value::Buf(s))
            }
            0x12 | 0x13 => {
                // Package・VarPackage
                let end = pkg_end(f)?;
                let count = if op == 0x12 { byte(f)? as usize } else { self.int_term(f, run)? as usize };
                let s = if run { self.alloc_vals(count, false)? } else { Span { start: 0, len: 0 } };
                let mut i = 0;
                while f.pos < end {
                    let element = if is_name_start(peek(f, 0)) {
                        let name = name(f)?;
                        self.lookup(f.scope, &name).map_or(Value::None, Value::Node)
                    } else {
                        self.term(f, run)?
                    };
                    if run && i < count {
                        self.vals[s.start as usize + i] = element;
                    }
                    i += 1;
                }
                Ok(Value::Pkg(s))
            }
            0x60..=0x67 => Ok(self.vars[f.local((op - 0x60) as usize)]),
            0x68..=0x6E => Ok(self.vars[f.arg((op - 0x68) as usize)]),
            0x70 => {
                // Store
                let v = self.term(f, run)?;
                self.finish(f, run, v)
            }
            0x9D => {
                // CopyObject
                let v = self.term(f, run)?;
                let t = self.target(f, run)?;
                if run {
                    match t {
                        Target::Node(n) if matches!(self.nodes[n as usize].obj, Obj::Data(_) | Obj::Lazy(_)) => {
                            let v = if (n as usize) < self.fixed { self.keep(v)? } else { v };
                            self.nodes[n as usize].obj = Obj::Data(v);
                        }
                        Target::Arg(i) | Target::Local(i) => self.vars[i] = self.own(v, i)?,
                        t => self.store(t, v)?,
                    }
                }
                Ok(v)
            }
            0x71 => {
                // RefOf
                let t = self.target(f, run)?;
                Ok(self.reference(t))
            }
            0x72..=0x74 | 0x77 | 0x79..=0x7F | 0x85 => {
                let a = self.term(f, run)?;
                let b = self.term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let result = if op == 0x73 {
                    self.concat(a, b)?
                } else {
                    let (a, b) = (self.to_int(a)?, self.to_int(b)?);
                    Value::Int(
                        match op {
                            0x72 => a.wrapping_add(b),
                            0x74 => a.wrapping_sub(b),
                            0x77 => a.wrapping_mul(b),
                            0x79 => a.checked_shl(b as u32).unwrap_or(0),
                            0x7A => a.checked_shr(b as u32).unwrap_or(0),
                            0x7B => a & b,
                            0x7C => !(a & b),
                            0x7D => a | b,
                            0x7E => !(a | b),
                            0x7F => a ^ b,
                            _ => a.checked_rem(b).ok_or(Error::Range)?,
                        } & self.ones,
                    )
                };
                self.finish(f, run, result)
            }
            0x84 => {
                // ConcatenateResTemplate：1 つめの終わりの印を外してつなぐ
                let a = self.term(f, run)?;
                let b = self.term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let (a, b) = (self.to_buf(a)?, self.to_buf(b)?);
                let a = Span { start: a.start, len: a.len.saturating_sub(2) };
                let joined = self.concat(Value::Buf(a), Value::Buf(b))?;
                self.finish(f, run, joined)
            }
            0x78 => {
                // Divide
                let a = self.int_term(f, run)?;
                let b = self.int_term(f, run)?;
                let (quotient, remainder) = if run { (a.checked_div(b).ok_or(Error::Range)?, a % b) } else { (0, 0) };
                self.finish(f, run, Value::Int(remainder))?;
                self.finish(f, run, Value::Int(quotient))
            }
            0x75 | 0x76 => {
                // Increment・Decrement
                let t = self.target(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                let v = self.read_target(&t)?;
                let v = self.to_int(v)?;
                let v = Value::Int(if op == 0x75 { v.wrapping_add(1) } else { v.wrapping_sub(1) } & self.ones);
                self.store(t, v)?;
                Ok(v)
            }
            0x80..=0x82 | 0x96..=0x99 => {
                let v = self.term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let result = match op {
                    0x80 => Value::Int(!self.to_int(v)? & self.ones),
                    0x81 => Value::Int(64 - self.to_int(v)?.leading_zeros() as u64),
                    0x82 => {
                        let v = self.to_int(v)?;
                        Value::Int(if v == 0 { 0 } else { v.trailing_zeros() as u64 + 1 })
                    }
                    0x96 => Value::Buf(self.to_buf(v)?),
                    0x97 => match self.resolve(v)? {
                        Value::Str(s) => Value::Str(s),
                        v => {
                            let v = self.to_int(v)?;
                            Value::Str(self.decimal(v)?)
                        }
                    },
                    0x98 => match self.resolve(v)? {
                        Value::Str(s) => Value::Str(s),
                        v => {
                            let v = self.to_int(v)?;
                            Value::Str(self.hex(v)?)
                        }
                    },
                    _ => match self.resolve(v)? {
                        Value::Str(s) => {
                            let text = &self.bytes[s.range()];
                            if text.starts_with(b"0x") || text.starts_with(b"0X") {
                                Value::Int(self.to_int(v)?)
                            } else {
                                let digits = text.iter().take_while(|c| c.is_ascii_digit());
                                Value::Int(digits.fold(0u64, |acc, &c| acc.wrapping_mul(10).wrapping_add((c - b'0') as u64)) & self.ones)
                            }
                        }
                        v => Value::Int(self.to_int(v)?),
                    },
                };
                self.finish(f, run, result)
            }
            0x9C => {
                // ToString
                let v = self.term(f, run)?;
                let limit = self.int_term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let s = self.to_str(v)?;
                let s = Span { start: s.start, len: s.len.min(limit.min(u32::MAX as u64) as u32) };
                self.finish(f, run, Value::Str(s))
            }
            0x9E => {
                // Mid
                let v = self.term(f, run)?;
                let at = self.int_term(f, run)?;
                let len = self.int_term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let v = self.resolve(v)?;
                let s = match v {
                    Value::Str(s) => s,
                    other => self.to_buf(other)?,
                };
                let start = at.min(s.len as u64) as u32;
                let len = len.min((s.len - start) as u64) as u32;
                let part = Span { start: s.start + start, len };
                let result = if let Value::Str(_) = v { Value::Str(part) } else { Value::Buf(part) };
                self.finish(f, run, result)
            }
            0x83 => {
                // DerefOf
                let v = self.term(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                match v {
                    Value::Node(n) => self.read_node(n),
                    v => self.resolve(v),
                }
            }
            0x86 => {
                // Notify
                self.target(f, run)?;
                self.term(f, run)?;
                Ok(Value::None)
            }
            0x87 | 0x8E => {
                // SizeOf・ObjectType
                let t = self.target(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                if let Target::Node(n) = t {
                    self.materialize(n)?;
                }
                if op == 0x8E
                    && let Target::Node(n) = t
                {
                    let kind = match self.nodes[n as usize].obj {
                        Obj::Device => 6,
                        Obj::Event => 7,
                        Obj::Method { .. } | Obj::Osi => 8,
                        Obj::Mutex => 9,
                        Obj::Region { .. } => 10,
                        Obj::Field { .. } => 5,
                        Obj::BufField { .. } => 14,
                        Obj::Data(v) => self.type_of(v),
                        _ => 0,
                    };
                    return Ok(Value::Int(kind));
                }
                let v = match t {
                    Target::Node(n) => match self.nodes[n as usize].obj {
                        Obj::Data(v) => v,
                        _ => self.read_node(n)?,
                    },
                    t => self.read_target(&t)?,
                };
                let v = self.resolve(v)?;
                Ok(Value::Int(if op == 0x8E {
                    self.type_of(v)
                } else {
                    match v {
                        Value::Str(s) | Value::Buf(s) | Value::Pkg(s) => s.len as u64,
                        _ => return Err(Error::Type),
                    }
                }))
            }
            0x88 => {
                // Index
                let v = self.term(f, run)?;
                let i = self.int_term(f, run)?;
                if !run {
                    return self.finish(f, run, Value::None);
                }
                let r = match self.resolve(v)? {
                    Value::Pkg(s) if i < s.len as u64 => Value::Slot(s.start + i as u32),
                    Value::Buf(s) | Value::Str(s) if i < s.len as u64 => Value::Byte(s.start + i as u32),
                    _ => return Err(Error::Range),
                };
                self.finish(f, run, r)
            }
            0x89 => {
                // Match
                let pkg = self.term(f, run)?;
                let op1 = byte(f)?;
                let v1 = self.term(f, run)?;
                let op2 = byte(f)?;
                let v2 = self.term(f, run)?;
                let start = self.int_term(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                let Value::Pkg(s) = self.resolve(pkg)? else { return Err(Error::Type) };
                for i in start..s.len as u64 {
                    let element = self.vals[(s.start as u64 + i) as usize];
                    if matches!(self.resolve(element)?, Value::None) {
                        continue;
                    }
                    if self.matches(element, op1, v1)? && self.matches(element, op2, v2)? {
                        return Ok(Value::Int(i));
                    }
                }
                Ok(Value::Int(self.ones))
            }
            0x8A | 0x8B | 0x8C | 0x8D | 0x8F => {
                // CreateDWordField・WordField・ByteField・BitField・QWordField
                let buf = self.term(f, run)?;
                let index = self.int_term(f, run)?;
                let name = name(f)?;
                if run {
                    let (bit, len) = match op {
                        0x8A => (index * 8, 32),
                        0x8B => (index * 8, 16),
                        0x8C => (index * 8, 8),
                        0x8D => (index, 1),
                        _ => (index * 8, 64),
                    };
                    self.buffer_field(f.scope, &name, buf, bit, len)?;
                }
                Ok(Value::None)
            }
            0x90 | 0x91 => {
                let a = self.int_term(f, run)?;
                let b = self.int_term(f, run)?;
                Ok(self.boolean(if op == 0x90 { a != 0 && b != 0 } else { a != 0 || b != 0 }))
            }
            0x92 => {
                // LNot。LNotEqual・LLessEqual・LGreaterEqual は、この後ろに LEqual などが続く
                let inverse = peek(f, 0);
                if matches!(inverse, 0x93..=0x95) {
                    f.pos += 1;
                    let a = self.term(f, run)?;
                    let b = self.term(f, run)?;
                    if !run {
                        return Ok(Value::None);
                    }
                    let order = self.compare(a, b)?;
                    return Ok(self.boolean(!Self::ordered(inverse, order)));
                }
                let v = self.int_term(f, run)?;
                Ok(self.boolean(v == 0))
            }
            0x93..=0x95 => {
                let a = self.term(f, run)?;
                let b = self.term(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                let order = self.compare(a, b)?;
                Ok(self.boolean(Self::ordered(op, order)))
            }
            0x5B => self.ext_term(f, run),
            _ if is_name_start(op) => {
                f.pos -= 1;
                let name = name(f)?;
                let node = self.lookup(f.scope, &name);
                let argc = match node.map(|n| self.nodes[n as usize].obj) {
                    Some(Obj::Method { args, .. }) => args as usize,
                    Some(Obj::Osi) => 1,
                    _ => 0,
                };
                let mut args = [Value::None; 7];
                for arg in args.iter_mut().take(argc) {
                    *arg = self.term(f, run)?;
                }
                if !run {
                    return Ok(Value::None);
                }
                let node = node.ok_or(Error::Name)?;
                match self.nodes[node as usize].obj {
                    Obj::Method { .. } | Obj::Osi => self.call(node, &args[..argc]),
                    _ => self.read_node(node),
                }
            }
            _ => Err(Error::Op),
        }
    }

    fn ext_term(&mut self, f: &mut Frame, run: bool) -> Res<Value> {
        let op = byte(f)?;
        match op {
            0x12 => {
                // CondRefOf。名前がなければ偽
                let found = if is_name_start(peek(f, 0)) {
                    let name = name(f)?;
                    self.lookup(f.scope, &name).map(Value::Node)
                } else {
                    match self.target(f, run)? {
                        t @ (Target::Local(_) | Target::Arg(_) | Target::Ref(_)) => Some(self.reference(t)),
                        _ => None,
                    }
                };
                let t = self.target(f, run)?;
                if !run {
                    return Ok(Value::None);
                }
                if let Some(r) = found {
                    self.store(t, r)?;
                }
                Ok(self.boolean(found.is_some()))
            }
            0x13 => {
                // CreateField
                let buf = self.term(f, run)?;
                let bit = self.int_term(f, run)?;
                let len = self.int_term(f, run)?;
                let name = name(f)?;
                if run {
                    self.buffer_field(f.scope, &name, buf, bit, len)?;
                }
                Ok(Value::None)
            }
            0x21 | 0x22 => {
                // Stall・Sleep
                let time = self.int_term(f, run)?;
                if run {
                    if op == 0x21 { self.host.stall(time) } else { self.host.sleep(time) }
                }
                Ok(Value::None)
            }
            0x23 => {
                // Acquire。ほかに同時に実行するものがないので、いつでも取れる
                self.target(f, run)?;
                f.pos += 2;
                Ok(Value::Int(0))
            }
            0x24 | 0x26 | 0x27 => {
                // Signal・Reset・Release
                self.target(f, run)?;
                Ok(Value::None)
            }
            0x25 => {
                // Wait
                self.target(f, run)?;
                self.term(f, run)?;
                Ok(Value::Int(0))
            }
            0x28 | 0x29 => {
                // FromBCD・ToBCD
                let mut v = self.int_term(f, run)?;
                let mut result = 0u64;
                let mut scale = 1u64;
                while v != 0 {
                    if op == 0x28 {
                        result += (v & 0xF) * scale;
                        v >>= 4;
                        scale *= 10;
                    } else {
                        result |= (v % 10) * scale;
                        v /= 10;
                        scale <<= 4;
                    }
                }
                self.finish(f, run, Value::Int(result & self.ones))
            }
            0x30 => Ok(Value::Int(2)),
            0x31 => Ok(Value::None),
            0x33 => Ok(Value::Int(if run { self.host.timer() } else { 0 })),
            _ => Err(Error::Op),
        }
    }

    fn buffer_field(&mut self, scope: u16, name: &Name, buf: Value, bit: u64, len: u64) -> Res<()> {
        let buf = match self.resolve(buf)? {
            Value::Buf(s) => s,
            _ => return Err(Error::Type),
        };
        if bit + len > buf.len as u64 * 8 {
            return Err(Error::Range);
        }
        self.define(scope, name, Obj::BufField { buf, bit: bit as u32, len: len as u32 })?;
        Ok(())
    }

    fn type_of(&self, v: Value) -> u64 {
        match v {
            Value::Int(_) => 1,
            Value::Str(_) => 2,
            Value::Buf(_) => 3,
            Value::Pkg(_) => 4,
            _ => 0,
        }
    }

    fn boolean(&self, b: bool) -> Value {
        Value::Int(if b { self.ones } else { 0 })
    }

    fn ordered(op: u8, order: core::cmp::Ordering) -> bool {
        use core::cmp::Ordering::*;
        match op {
            0x93 => order == Equal,
            0x94 => order == Greater,
            _ => order == Less,
        }
    }

    fn matches(&mut self, element: Value, op: u8, v: Value) -> Res<bool> {
        use core::cmp::Ordering::*;
        if op == 0 {
            return Ok(true);
        }
        let order = self.compare(element, v)?;
        Ok(match op {
            1 => order == Equal,
            2 => order != Greater,
            3 => order == Less,
            4 => order != Less,
            _ => order == Greater,
        })
    }
}

