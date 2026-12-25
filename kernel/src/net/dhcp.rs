// DHCP: 自分のIPアドレス・ルーター・DNSサーバーを、LANのDHCPサーバーに教えてもらう
//   DISCOVER（誰かIPちょうだい）→ OFFER（これどう？）→ REQUEST（それください）→ ACK（どうぞ）
use super::{Config, Ip, Mac, udp};
use crate::timer;

const CLIENT_PORT: u16 = 68;
const SERVER_PORT: u16 = 67;
const MAGIC: [u8; 4] = [99, 130, 83, 99]; // ここからオプションが始まる印
const OPTIONS: usize = 240;               // オプションが始まる位置

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

const OPT_MASK: u8 = 1;
const OPT_ROUTER: u8 = 3;
const OPT_DNS: u8 = 6;
const OPT_REQUESTED_IP: u8 = 50;
const OPT_TYPE: u8 = 53;
const OPT_SERVER: u8 = 54;
const OPT_PARAMS: u8 = 55;
const OPT_END: u8 = 255;

#[derive(Clone, Copy)]
pub enum Error {
    Send,
    NoOffer,
    NoAck,
    Rejected,
    NoEthernetTx,
    NoEthernetRx,
    InvalidOffer,
    TrafficWithoutOffer,
}

fn send(xid: u32, mac: Mac, secs: u16, requested: Option<(Ip, Ip)>) -> bool {
    let mut msg = [0u8; 300];
    msg[0..4].copy_from_slice(&[1, 1, 6, 0]); // 要求, Ethernet, MACは6byte
    super::put32(&mut msg[4..], xid);
    super::put16(&mut msg[8..], secs);
    super::put16(&mut msg[10..], 0x8000);    // 返事はブロードキャストで（まだIPがないので）
    msg[28..34].copy_from_slice(&mac);
    msg[236..240].copy_from_slice(&MAGIC);
    let mut i = OPTIONS;
    let mut option = |code: u8, value: &[u8]| {
        msg[i] = code;
        msg[i + 1] = value.len() as u8;
        msg[i + 2..i + 2 + value.len()].copy_from_slice(value);
        i += 2 + value.len();
    };
    option(OPT_TYPE, &[if requested.is_some() { REQUEST } else { DISCOVER }]);
    if let Some((ip, server)) = requested {
        option(OPT_REQUESTED_IP, &ip);
        option(OPT_SERVER, &server);
    }
    option(OPT_PARAMS, &[OPT_MASK, OPT_ROUTER, OPT_DNS]);
    msg[i] = OPT_END;
    udp::send(CLIENT_PORT, [255; 4], SERVER_PORT, &msg)
}

// オプションの中から code のものを探す
fn find(options: &[u8], code: u8) -> Option<&[u8]> {
    let mut i = 0;
    while i < options.len() {
        match options[i] {
            0 => i += 1, // 詰め物
            OPT_END => break,
            found => {
                let len = *options.get(i + 1)? as usize;
                let value = options.get(i + 2..i + 2 + len)?;
                if found == code {
                    return Some(value);
                }
                i += 2 + len;
            }
        }
    }
    None
}

fn ip(value: Option<&[u8]>) -> Ip {
    value.and_then(|v| v.get(..4)).map(|v| v.try_into().unwrap()).unwrap_or([0; 4])
}

// 他の端末宛てや別のやりとりの返事が届いても、同じ期限を使う。
fn wait_reply(
    xid: u32, mac: Mac, requested: Option<(Ip, Ip)>, end: u64, buf: &mut [u8], invalid_offer: &mut bool,
) -> Option<(u8, usize)> {
    loop {
        let remaining = end.checked_sub(timer::ticks()).filter(|&ms| ms > 0)?;
        let len = udp::recv(buf, remaining)?;
        let msg = &buf[..len];
        if len <= OPTIONS || msg[..3] != [2, 1, 6] || super::get32(&msg[4..]) != xid
            || msg[28..34] != mac || msg[236..240] != MAGIC
        {
            continue;
        }
        let options = &msg[OPTIONS..];
        let server = ip(find(options, OPT_SERVER));
        match (requested, find(options, OPT_TYPE)) {
            (None, Some(&[OFFER])) => {
                if msg[16..20] != [0; 4] && server != [0; 4] {
                    return Some((OFFER, len));
                }
                *invalid_offer = true;
            }
            (Some((_, selected)), Some(&[NAK])) if server == selected => return Some((NAK, len)),
            (Some((addr, selected)), Some(&[ACK])) if msg[16..20] == addr && (server == selected || server == [0; 4]) => {
                return Some((ACK, len));
            }
            _ => {}
        }
    }
}

fn exchange(
    xid: u32, mac: Mac, start: u64, offer: Option<(Ip, Ip, u16)>, buf: &mut [u8],
) -> Result<(usize, u16), Error> {
    let requested = offer.map(|(addr, server, _)| (addr, server));
    let mut sent = false;
    let mut invalid_offer = false;
    for delay in [2_000, 4_000, 8_000] {
        let now = timer::ticks();
        // REQUEST は OFFER を得たときの DISCOVER と同じ secs で送る。
        let secs = offer.map_or(((now - start) / 1000) as u16, |(_, _, secs)| secs);
        sent |= send(xid, mac, secs, requested);
        let end = now + delay + u64::from(super::random() % 501);
        match wait_reply(xid, mac, requested, end, buf, &mut invalid_offer) {
            Some((NAK, _)) => return Err(Error::Rejected),
            Some((_, len)) => return Ok((len, secs)),
            None => {}
        }
    }
    Err(match (sent, requested) {
        (false, _) => Error::Send,
        (true, None) if invalid_offer => Error::InvalidOffer,
        (true, None) => Error::NoOffer,
        (true, _) => Error::NoAck,
    })
}

pub fn run() -> Result<Config, Error> {
    let mac = super::mac().ok_or(Error::Send)?;
    let xid = super::random();
    let start = timer::ticks();
    let mut buf = [0u8; 576];
    udp::listen(CLIENT_PORT, None, SERVER_PORT);
    // 以前の通信を除き、DISCOVER の間に LAN コントローラが数えたフレームを見る。
    let _ = super::take_frame_counts();
    let (len, secs) = match exchange(xid, mac, start, None, &mut buf) {
        Err(Error::NoOffer) => {
            let error = match super::take_frame_counts() {
                Some(counts) if counts.good_tx == 0 => Error::NoEthernetTx,
                Some(counts) if counts.good_rx == 0 => Error::NoEthernetRx,
                Some(_) => Error::TrafficWithoutOffer,
                None => Error::NoOffer,
            };
            return Err(error);
        }
        result => result?,
    };
    let addr = ip(buf.get(16..20));
    let server = ip(find(&buf[OPTIONS..len], OPT_SERVER));
    let (len, _) = exchange(xid, mac, start, Some((addr, server, secs)), &mut buf)?;
    let options = &buf[OPTIONS..len];
    let config = Config {
        ip: ip(buf.get(16..20)),
        mask: ip(find(options, OPT_MASK)),
        gateway: ip(find(options, OPT_ROUTER)),
        dns: ip(find(options, OPT_DNS)),
    };
    super::set_config(config);
    Ok(config)
}
