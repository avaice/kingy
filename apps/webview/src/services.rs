// kingy.findServices: LAN のサービス（プリンターなど）を探す。聞くのはカーネル（kernel/src/net/mdns.rs）で、届いた返事をここで読む
use crate::api::require;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use i3engine_js::{R, Value, Vm};
use web::binding::str_arg;

const HEADER_SIZE: usize = 12;
const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const MAX_NAME: usize = 255;
const RECORD: usize = 6; // 返事の前に付いている、送り主の IP アドレスと長さ

// DNS の名前。[長さ, 文字, …] の並びで、終わりの 0 は付けない
type Name = Vec<u8>;

struct Service {
    id: Name,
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
        if len > 63 || name.len() + len >= MAX_NAME {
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

// 1つの返事に入っているサービスを足す。途中で壊れていれば、そこまでを使う
fn read_reply(kind: &[u8], src: [u8; 4], msg: &[u8], out: &mut Vec<Service>) {
    let (mut found, mut servers, mut texts, mut addresses) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut read = || -> Option<()> {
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
                TYPE_PTR if same(&owner, kind) => found.push(read_name(msg, start)?.0),
                TYPE_SRV => servers.push((owner, word(data, 4)?, read_name(msg, start + 6)?.0)),
                TYPE_TXT => texts.push((owner, read_text(data))),
                TYPE_A => addresses.push((owner, <[u8; 4]>::try_from(data).ok()?)),
                _ => {}
            }
            at = start + data.len();
        }
        Some(())
    };
    read();
    for id in found {
        if out.iter().any(|known| same(&known.id, &id)) {
            continue;
        }
        let Some((_, port, host)) = servers.iter().find(|(owner, ..)| same(owner, &id)) else { continue };
        // 返事を送ってきたアドレスなら、つながることが分かっている
        let known = |address: &[u8; 4]| addresses.iter().any(|(owner, a)| same(owner, host) && a == address);
        let address = if known(&src) { src } else { addresses.iter().find(|(owner, _)| same(owner, host)).map_or(src, |(_, address)| *address) };
        let label = id.first().map_or(&[][..], |&len| &id[1..1 + len as usize]);
        let text = texts.iter().find(|(owner, _)| same(owner, &id)).map_or(Vec::new(), |(_, text)| text.clone());
        out.push(Service { name: String::from_utf8_lossy(label).into_owned(), address, port: *port, text, id });
    }
}

fn read_all(kind: &str, mut found: &[u8]) -> Vec<Service> {
    let mut name = Name::new();
    for label in kind.split('.') {
        name.push(label.len() as u8);
        name.extend_from_slice(label.as_bytes());
    }
    let mut out = Vec::new();
    while let Some((head, rest)) = found.split_at_checked(RECORD) {
        let Some((msg, next)) = rest.split_at_checked(u16::from_le_bytes([head[4], head[5]]) as usize) else { break };
        read_reply(&name, [head[0], head[1], head[2], head[3]], msg, &mut out);
        found = next;
    }
    out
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

// 探している途中なら undefined、できなければ "null"、見つけたものは JSON
pub fn find(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::External)?;
    let kind = str_arg(vm, args, 0)?;
    let mut buf = Box::new([0; kingy::SERVICES_MAX]);
    Ok(match kingy::find_services(&kind, &mut buf) {
        None => Value::UNDEFINED,
        Some(None) => vm.new_str("null"),
        Some(Some(size)) => vm.new_str(&json(&read_all(&kind, &buf[..size]))),
    })
}
