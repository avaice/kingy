// kingy.findServices: LAN のサービス（プリンターなど）を探す。聞くのはカーネル（kernel/src/net/mdns.rs）で、届いた返事をここで読む
use crate::api::{Static, require};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::net::Ipv4Addr;
use i3engine_js::{R, Value, Vm};
use web::binding::str_arg;

const HEADER_SIZE: usize = 12;
const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const CLASS_IN: u16 = 1;
const MAX_NAME: usize = 255; // 終わりの 0 も入れた長さ
const RECORD: usize = 6; // 返事の前に付いている、送り主の IP アドレスと長さ

// DNS の名前。[長さ, 文字, …] の並びで、終わりの 0 は付けない
type Name = Vec<u8>;

struct Service {
    name: String,
    address: [u8; 4],
    port: u16,
    text: Vec<(String, String)>,
}

fn word(msg: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(msg.get(at..at + 2)?.try_into().ok()?))
}

// at から始まる名前と、その次の位置
fn read_name(msg: &[u8], mut at: usize) -> Option<(Name, usize)> {
    let mut name = Name::new();
    let mut next = None;
    loop {
        let len = *msg.get(at)? as usize;
        if len == 0 {
            return Some((name, next.unwrap_or(at + 1)));
        }
        if len >> 6 == 3 {
            // 前に出た名前の続きを指す。必ず前へ戻るので、終わらないことはない
            let to = word(msg, at)? as usize & 0x3FFF;
            if to >= at {
                return None;
            }
            next.get_or_insert(at + 2);
            at = to;
            continue;
        }
        if len > 63 || name.len() + 1 + len >= MAX_NAME {
            return None;
        }
        name.extend_from_slice(msg.get(at..at + 1 + len)?);
        at += 1 + len;
    }
}

// 文字の大小だけが違う名前は同じ。長さは 63 までなので、大文字とは重ならない
fn same(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn read_text(data: &[u8]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    while let Some(item) = data.get(at).and_then(|&len| data.get(at + 1..at + 1 + len as usize)) {
        at += 1 + item.len();
        let split = item.iter().position(|&c| c == b'=').unwrap_or(item.len());
        let key = String::from_utf8_lossy(&item[..split]).to_ascii_lowercase();
        // 同じ項目は、最初のものを使う（RFC 6763 の 6.4）
        if !key.is_empty() && out.iter().all(|(known, _)| *known != key) {
            out.push((key, String::from_utf8_lossy(item.get(split + 1..).unwrap_or(&[])).into_owned()));
        }
    }
    out
}

// 届いた返事に入っているもの。1つのサービスの答えが、いくつかの返事に分かれることがある
#[derive(Default)]
struct Answers {
    found: Vec<Name>,
    servers: Vec<(Name, u16, Name, [u8; 4])>, // サービス、ポート、ホスト、送り主のアドレス
    texts: Vec<(Name, Vec<(String, String)>)>,
    addresses: Vec<(Name, [u8; 4])>,
}

impl Answers {
    // 途中で壊れていれば、そこまでを使う
    fn read(&mut self, kind: &[u8], src: [u8; 4], msg: &[u8]) -> Option<()> {
        let mut at = HEADER_SIZE;
        for _ in 0..word(msg, 4)? {
            at = read_name(msg, at)?.1 + 4;
        }
        let records = word(msg, 6)? as usize + word(msg, 8)? as usize + word(msg, 10)? as usize;
        for _ in 0..records {
            let (owner, next) = read_name(msg, at)?;
            let start = next + 10;
            let data = msg.get(start..start + word(msg, next + 8)? as usize)?;
            match word(msg, next)? {
                TYPE_PTR if same(&owner, kind) => {
                    let id = read_name(msg, start)?.0;
                    if !id.is_empty() && !self.found.iter().any(|known| same(known, &id)) {
                        self.found.push(id);
                    }
                }
                TYPE_SRV => self.servers.push((owner, word(data, 4)?, read_name(msg, start + 6)?.0, src)),
                TYPE_TXT => self.texts.push((owner, read_text(data))),
                TYPE_A => self.addresses.push((owner, <[u8; 4]>::try_from(data).ok()?)),
                _ => {}
            }
            at = start + data.len();
        }
        Some(())
    }

    fn read_all(&mut self, kind: &[u8], mut replies: &[u8]) {
        while let Some((head, rest)) = replies.split_at_checked(RECORD) {
            let Some((msg, next)) = rest.split_at_checked(u16::from_le_bytes([head[4], head[5]]) as usize) else { break };
            self.read(kind, [head[0], head[1], head[2], head[3]], msg);
            replies = next;
        }
    }

    fn server(&self, id: &[u8]) -> Option<&(Name, u16, Name, [u8; 4])> {
        self.servers.iter().find(|(owner, ..)| same(owner, id))
    }

    fn text(&self, id: &[u8]) -> Option<&Vec<(String, String)>> {
        self.texts.iter().find(|(owner, _)| same(owner, id)).map(|(_, text)| text)
    }

    // 足りないものを聞く質問（RFC 6763 の 12）
    fn missing(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for id in &self.found {
            for (known, kind) in [(self.server(id).is_some(), TYPE_SRV), (self.text(id).is_some(), TYPE_TXT)] {
                let more = question(id, kind);
                if !known && out.len() + more.len() <= kingy::QUESTIONS_MAX {
                    out.extend(more);
                }
            }
        }
        out
    }

    // つなぐアドレス。返事を送ってきたアドレスなら、つながることが分かっている
    // ほかは、LAN の外に送らないように、プライベートなものだけを使う
    fn address(&self, host: &[u8], src: [u8; 4]) -> Option<[u8; 4]> {
        let mut all = self.addresses.iter().filter(|(owner, _)| same(owner, host)).map(|(_, address)| *address).peekable();
        if all.peek().is_none() || all.clone().any(|address| address == src) {
            return Some(src);
        }
        all.find(|&address| Ipv4Addr::from(address).is_private() || Ipv4Addr::from(address).is_link_local())
    }

    fn services(&self) -> Vec<Service> {
        self.found.iter().filter_map(|id| {
            let (_, port, host, src) = self.server(id)?;
            let label = &id[1..1 + id[0] as usize];
            Some(Service { name: String::from_utf8_lossy(label).into_owned(), address: self.address(host, *src)?, port: *port, text: self.text(id).cloned().unwrap_or_default() })
        }).collect()
    }
}

fn question(name: &[u8], kind: u16) -> Vec<u8> {
    let mut out = Vec::from(name);
    out.push(0);
    out.extend(kind.to_be_bytes());
    out.extend(CLASS_IN.to_be_bytes());
    out
}

// _ipp._tcp.local など。正しくなければ None
fn name_of(text: &str) -> Option<Name> {
    let mut name = Name::new();
    for label in text.split('.') {
        name.push(u8::try_from(label.len()).ok().filter(|len| (1..64).contains(len))?);
        name.extend_from_slice(label.as_bytes());
    }
    Some(name).filter(|name| name.len() < MAX_NAME)
}

fn json(services: &[Service]) -> String {
    let mut out = String::from("[");
    for (i, s) in services.iter().enumerate() {
        out.push_str(if i == 0 { "{\"name\":" } else { ",{\"name\":" });
        ai::json::quote(&mut out, &s.name);
        let [a, b, c, d] = s.address;
        out.push_str(&format!(",\"address\":\"{a}.{b}.{c}.{d}\",\"port\":{},\"text\":{{", s.port));
        for (j, (key, value)) in s.text.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            ai::json::quote(&mut out, key);
            out.push(':');
            ai::json::quote(&mut out, value);
        }
        out.push_str("}}");
    }
    out.push(']');
    out
}

// 足りないものを聞き直している間、覚えておくもの
struct Asking {
    kind: Name,
    questions: Vec<u8>,
    answers: Answers,
}

static ASKING: Static<Option<Asking>> = Static(UnsafeCell::new(None));

// 探している途中なら undefined、できなければ "null"、見つけたものは JSON
pub fn find(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::External)?;
    let Some(kind) = name_of(&str_arg(vm, args, 0)?) else { return Ok(vm.new_str("null")) };
    let again = ASKING.get().take().filter(|asking| asking.kind == kind);
    let first = again.is_none();
    let mut asking = again.unwrap_or_else(|| Asking { questions: question(&kind, TYPE_PTR), kind, answers: Answers::default() });
    let mut buf = Box::new([0; kingy::SERVICES_MAX]);
    match kingy::find_services(&asking.questions, &mut buf) {
        None => {
            if !first {
                *ASKING.get() = Some(asking);
            }
            return Ok(Value::UNDEFINED);
        }
        Some(None) => return Ok(vm.new_str("null")),
        Some(Some(size)) => asking.answers.read_all(&asking.kind, &buf[..size]),
    }
    if first {
        asking.questions = asking.answers.missing();
        if !asking.questions.is_empty() {
            *ASKING.get() = Some(asking);
            return Ok(Value::UNDEFINED);
        }
    }
    Ok(vm.new_str(&json(&asking.answers.services())))
}
