// Atheros の無線LAN（AR5212 系。ThinkPad X40 などの mini-PCI カード）
//   ファームウェアはいらない。Linux の ath5k（ISC ライセンス）の初期化手順を移した
//   使うのは 2.4GHz（11b/g）だけ。つなげるのは WPA2-PSK（CCMP）とパスワードのないネットワーク
//   暗号はソフトウェアで行い、割り込みは使わずに受け取った記述子を見に行く

mod eeprom;
mod hw;
mod phy;
mod power;
mod regs;


use crate::js_driver::radio::api::{self, LogPart};
use api::{NetDevice, WifiDevice};
use core::marker::PhantomPinned;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use driver::{FrameCounts, Network, Pci, WifiError};
use hw::{Hw, MODE_11G};
use wifi::Mac;
use wifi::ccmp;
use wifi::crypto::Aes128;
use wifi::frame::{self, Bss, Security};
use wifi::wpa::{self, Supplicant};

const REGS_SIZE: usize = 0x10000;
const RX_COUNT: usize = 16;
const RX_DESC_SIZE: usize = 24;
const RX_BUF_SIZE: usize = 2400;
const RX_PAGES: usize = (RX_COUNT * RX_BUF_SIZE).div_ceil(4096);
const TX_DESC: usize = 512; // 記述子のページの中の位置
const TX_BUF: usize = 2048;
const FRAME_SIZE: usize = 2400;
const FCS_SIZE: usize = 4;

// 受け取る記述子
const RX_DONE: u32 = 0x1;
const RX_OK: u32 = 0x2;
const RX_CRC_ERROR: u32 = 0x4;
const RX_DECRYPT_ERROR: u32 = 0x8;
const RX_PHY_ERROR: u32 = 0x10;
const RX_MIC_ERROR: u32 = 0x20;
const RX_LEN: u32 = 0xfff;
const RX_MORE: u32 = 0x1000;

// 送る記述子
const TX_CLRDMASK: u32 = 0x0100_0000;
const TX_NOACK: u32 = 0x0100_0000;
const TX_DONE: u32 = 0x1;
const TX_OK: u32 = 0x1;
const TX_POWER: u32 = 63; // 機器の上限（実際は EEPROM の値で抑えられる）

// 受け取るフレーム（自分宛て・グループ宛て・全員宛て・ビーコン）
const RX_FILTER: u32 = 0x01 | 0x02 | 0x04 | 0x10;

// 機器のレートの番号
const RATE_1M: u8 = 0x1b;
const RATE_2M: u8 = 0x1a;
const RATE_11M: u8 = 0x18;
const RATE_24M: u8 = 0x09;

const CALIBRATE_MS: u64 = 10_000;
const BEACON_LOSS_MS: u64 = 10_000;

static mut DEVICE: Wifi = Wifi::new();
static mut RX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];
static mut TX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];

use super::plan;
pub(super) fn attach(pci: Pci) -> Option<u64> {
    let regs = api::map_mmio(pci.bar0(), REGS_SIZE)?;
    pci.enable();
    let hw = unsafe { &mut (*(&raw mut DEVICE)).hw };
    hw.regs = regs;
    Some(hw.identify() as u64)
}
pub(super) fn revisions() -> Option<u64> {
    unsafe { (&mut *(&raw mut DEVICE)).hw.revisions() }
}
pub(super) fn calibration(field: u64) -> Option<u64> {
    let hw = unsafe { &(*(&raw const DEVICE)).hw };
    let m = hw.mode;
    let ee = &hw.ee;
    Some(match field {
        0 => ee.ob[m][0],
        1 => ee.db[m][0],
        2 => ee.xpd[m],
        3 => ee.x_gain[m],
        4 => ee.i_gain[m],
        5 => ee.pdc_to_idx[m][0],
        6 => ee.pdc_to_idx[m][usize::from(ee.pd_gains[m] > 1)],
        _ => return None,
    } as u64)
}
pub(super) fn calibrate(radio: u64, rev: u64, retry: bool) -> Option<u64> {
    let hw = unsafe { &mut (*(&raw mut DEVICE)).hw };
    if let Err(error) = hw.load_calibration(radio, rev, retry) {
        api::log(&[LogPart::Text(b"ath5k: "), LogPart::Text(error)]);
        return None;
    }
    Some(hw.mode as u64)
}

pub(super) fn bind(pci: Pci, name: &'static [u8]) -> Option<()> {
    let desc = api::alloc_dma()?;
    let Some(bufs) = api::alloc_dma_pages(RX_PAGES) else {
        api::free_dma_pages(desc, 1);
        return None;
    };
    let device = unsafe { &mut *(&raw mut DEVICE) };
    (device.pci, device.desc, device.bufs) = (Some(pci), desc, bufs);
    api::register_wifi(70, device, name);
    Some(())
}

fn frequency(channel: u8) -> u32 {
    if channel == 14 { 2484 } else { 2407 + 5 * channel as u32 }
}

struct Wifi {
    pci: Option<Pci>,
    hw: Hw,
    desc: usize, // 記述子のページ（受け取る記述子の輪と、送る記述子1つ、送るフレーム）
    bufs: usize, // 受け取るフレームの置き場
    open: bool,
    joined: bool,
    channel: u8,
    rx_next: usize,
    rx_tail: usize, // 自分を指している最後の記述子
    tx_busy: bool,  // 送る記述子を機器が使っている
    sequence: u16,
    scanning: bool,
    ssid: [u8; 32],
    ssid_len: usize, // 0 なら、まわりのネットワークを全部探している
    security: Security,
    found: Option<(Bss, i32)>,
    bss: Option<Bss>,
    auth: Option<bool>,
    assoc: Option<Result<u16, u16>>,
    supplicant: Option<Supplicant>,
    tk: Option<Aes128>,
    gtk: [Option<Aes128>; 4],
    tx_pn: u64,
    encrypted: bool,
    up: bool,
    last_pn: u64,
    group_pn: [u64; 4],
    left: Option<u16>,
    last_seen: u64, // アクセスポイントのフレームが最後に届いた時刻
    last_calibrate: u64,
    counts: FrameCounts,
    _shared: PhantomPinned,
}

impl Wifi {
    const fn new() -> Wifi {
        Wifi {
            pci: None,
            hw: Hw::new(),
            desc: 0,
            bufs: 0,
            open: false,
            joined: false,
            channel: 0,
            rx_next: 0,
            rx_tail: 0,
            tx_busy: false,
            sequence: 0,
            scanning: false,
            ssid: [0; 32],
            ssid_len: 0,
            security: Security::Open,
            found: None,
            bss: None,
            auth: None,
            assoc: None,
            supplicant: None,
            tk: None,
            gtk: [None, None, None, None],
            tx_pn: 0,
            encrypted: false,
            up: false,
            last_pn: 0,
            group_pn: [0; 4],
            left: None,
            last_seen: 0,
            last_calibrate: 0,
            counts: FrameCounts { good_tx: 0, good_rx: 0 },
            _shared: PhantomPinned,
        }
    }

    // ---- 記述子 ----

    fn rx_desc(&self, i: usize) -> *mut u32 {
        (self.desc + i * RX_DESC_SIZE) as *mut u32
    }

    fn rx_addr(&self, i: usize) -> u32 {
        (self.desc + i * RX_DESC_SIZE) as u32
    }

    fn rx_buf(&self, i: usize) -> usize {
        self.bufs + i * RX_BUF_SIZE
    }

    fn tx_desc(&self) -> *mut u32 {
        (self.desc + TX_DESC) as *mut u32
    }

    // 受け取る記述子を並べ直す。最後の記述子は自分を指し、機器はそこで止まる
    fn init_rx(&mut self) {
        for i in 0..RX_COUNT {
            let next = if i + 1 < RX_COUNT { self.rx_addr(i + 1) } else { self.rx_addr(i) };
            self.arm_rx(i, next);
        }
        (self.rx_next, self.rx_tail) = (0, RX_COUNT - 1);
        fence(Ordering::SeqCst);
        self.hw.set_rx_filter(RX_FILTER);
        self.hw.start_rx(self.rx_addr(0));
    }

    fn arm_rx(&self, i: usize, link: u32) {
        let d = self.rx_desc(i);
        unsafe {
            write_volatile(d, link);
            write_volatile(d.add(1), self.rx_buf(i) as u32);
            write_volatile(d.add(2), 0);
            write_volatile(d.add(3), RX_BUF_SIZE as u32);
            write_volatile(d.add(4), 0);
            write_volatile(d.add(5), 0);
        }
    }

    // 受け取った記述子を1つ取り出し、フレームを RX_FRAME に写す。(長さ, 信号の強さ dBm)
    // 読めないフレームは長さ 0 で返す
    fn next_rx(&mut self) -> Option<(usize, i32)> {
        let i = self.rx_next;
        let d = self.rx_desc(i);
        let (stat0, stat1) = unsafe { (read_volatile(d.add(4)), read_volatile(d.add(5))) };
        if stat1 & RX_DONE == 0 {
            return None;
        }
        if self.hw.read(regs::RXDP) == self.rx_addr(i) {
            return None; // 機器がまだ自分を指す記述子を使っている
        }
        fence(Ordering::SeqCst);
        let mut result = (0, 0);
        let len = (stat0 & RX_LEN) as usize;
        let bad = RX_CRC_ERROR | RX_PHY_ERROR | RX_MIC_ERROR;
        let ok = stat1 & RX_OK != 0 || stat1 & (bad | RX_DECRYPT_ERROR) == RX_DECRYPT_ERROR;
        if ok && stat1 & bad == 0 && stat0 & RX_MORE == 0 && len > FCS_SIZE && len <= RX_BUF_SIZE {
            let len = len - FCS_SIZE;
            let src = unsafe { core::slice::from_raw_parts(self.rx_buf(i) as *const u8, len) };
            let buf = unsafe { &mut *(&raw mut RX_FRAME) };
            buf[..len].copy_from_slice(src);
            let rssi = ((stat0 >> 20) & 0xff) as i32;
            let rssi = if rssi > 127 { 0 } else { rssi };
            result = (len, rssi + self.hw.noise_floor as i32);
        }
        // 使い終わった記述子を最後につなぎ直す
        self.arm_rx(i, self.rx_addr(i));
        fence(Ordering::SeqCst);
        unsafe { write_volatile(self.rx_desc(self.rx_tail), self.rx_addr(i)) };
        self.rx_tail = i;
        self.rx_next = (i + 1) % RX_COUNT;
        Some(result)
    }

    // 届いているフレームを処理する。Ethernet にして渡すフレームがあれば、その長さを返す
    fn poll(&mut self, mut out: Option<&mut [u8]>) -> Option<usize> {
        if !self.open {
            return None;
        }
        for _ in 0..RX_COUNT {
            let (len, signal) = self.next_rx()?;
            if len < frame::HEADER_SIZE {
                continue;
            }
            if let Some(len) = self.rx_frame(len, signal, out.as_deref_mut()) {
                return Some(len);
            }
        }
        None
    }

    fn wait(&mut self, ms: u64, done: impl Fn(&Wifi) -> bool) -> bool {
        let end = api::now() + ms;
        loop {
            if !self.up {
                self.poll(None);
            }
            if done(self) {
                return true;
            }
            if api::now() >= end {
                return false;
            }
            api::rest();
        }
    }

    // ---- 送る ----

    // 前に送ったフレームが終わるのを待つ
    fn finish_tx(&mut self) {
        if !self.tx_busy {
            return;
        }
        let d = self.tx_desc();
        for _ in 0..2000 {
            if unsafe { read_volatile(d.add(7)) } & TX_DONE != 0 {
                break;
            }
            api::delay_us(25);
        }
        let (stat0, stat1) = unsafe { (read_volatile(d.add(6)), read_volatile(d.add(7))) };
        if stat1 & TX_DONE != 0 && stat0 & TX_OK != 0 {
            self.counts.good_tx += 1;
        }
        for _ in 0..40 {
            if !self.hw.tx_active() {
                break;
            }
            api::delay_us(25);
        }
        if stat1 & TX_DONE == 0 || self.hw.tx_active() {
            self.hw.stop_tx();
        }
        self.tx_busy = false;
    }

    // TX_FRAME[..len] の 802.11 のフレームを送る。通し番号と時間の欄はここで書く
    fn send_80211(&mut self, len: usize, data: bool) -> bool {
        if !self.open || len > 4096 - TX_BUF {
            return false;
        }
        self.finish_tx();
        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        let group = frame[4] & 1 != 0;
        let duration = if group {
            0
        } else {
            hw::frame_duration(10, 10, false, false) as u16
        };
        frame[2..4].copy_from_slice(&duration.to_le_bytes());
        frame[22..24].copy_from_slice(&(self.sequence << 4).to_le_bytes());
        self.sequence = (self.sequence + 1) & 0xFFF;
        let buf = self.desc + TX_BUF;
        unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len) }.copy_from_slice(&frame[..len]);
        // つないだ後のデータは速いレートから試し、届かなければ遅くする
        let (rates, tries): ([u8; 3], [u32; 3]) = if group {
            ([RATE_1M; 3], [1, 0, 0])
        } else if data && self.up {
            if self.hw.mode == MODE_11G {
                ([RATE_24M, RATE_11M, RATE_1M], [2, 2, 4])
            } else {
                ([RATE_11M, RATE_2M, RATE_1M], [2, 2, 4])
            }
        } else {
            ([RATE_1M; 3], [4, 0, 0])
        };
        let d = self.tx_desc();
        unsafe {
            write_volatile(d, 0);
            write_volatile(d.add(1), buf as u32);
            write_volatile(d.add(2), ((len + FCS_SIZE) as u32 & 0xfff) | TX_POWER << 16 | TX_CLRDMASK);
            write_volatile(d.add(3), (len as u32 & 0xfff) | if group { TX_NOACK } else { 0 });
            write_volatile(d.add(4), tries[0] << 16 | tries[1] << 20 | tries[2] << 24);
            write_volatile(d.add(5), rates[0] as u32 | (rates[1] as u32) << 5 | (rates[2] as u32) << 10);
            write_volatile(d.add(6), 0);
            write_volatile(d.add(7), 0);
        }
        fence(Ordering::SeqCst);
        self.hw.start_tx(d as u32);
        self.tx_busy = true;
        true
    }

    fn send_ethernet(&mut self, eth: &[u8], encrypt: bool) -> bool {
        let Some(bss) = self.bss else {
            return false;
        };
        self.finish_tx();
        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        let Some(mut len) = frame::from_ethernet(frame, eth, &bss.bssid, false) else {
            return false;
        };
        if encrypt {
            let Some(tk) = &self.tk else {
                return false;
            };
            self.tx_pn += 1;
            let Some(sealed) = ccmp::encrypt(frame, len, tk, self.tx_pn, 0) else {
                return false;
            };
            len = sealed;
        }
        self.send_80211(len, true)
    }

    // ---- 受け取る ----

    fn rx_frame(&mut self, len: usize, signal: i32, out: Option<&mut [u8]>) -> Option<usize> {
        let buf = unsafe { &mut *(&raw mut RX_FRAME) };
        if let Some(bss) = self.bss
            && buf[10..16] == bss.bssid
        {
            self.last_seen = api::now();
        }
        if buf[0] & 0x0C == 0 {
            let frame = &buf[..len];
            if self.scanning
                && let Some(bss) = frame::parse_beacon(frame, self.channel)
                && bss.channel == self.channel
            {
                if self.ssid_len == 0 {
                    api::found_network(Network {
                        ssid: bss.ssid,
                        ssid_len: bss.ssid_len,
                        signal,
                        security: match bss.security {
                            Security::Open => driver::Security::Open,
                            Security::Wpa2Psk => driver::Security::Password,
                            Security::Unsupported => driver::Security::Unsupported,
                        },
                    });
                } else if bss.ssid() == &self.ssid[..self.ssid_len]
                    && bss.security == self.security // 同じ名前で暗号のない偽物にはつながない
                    && self.found.is_none_or(|(_, best)| signal > best)
                {
                    self.found = Some((bss, signal));
                }
            }
            let bssid = self.bss?.bssid;
            if let Some(ok) = frame::auth_ok(frame, &bssid) {
                self.auth = Some(ok);
            } else if let Some(result) = frame::assoc_response(frame, &bssid) {
                self.assoc = Some(result);
            } else if let Some(reason) = frame::disconnected(frame, &bssid) {
                if self.up {
                    api::log(&[LogPart::Text(b"ath5k: disconnected, reason "), LogPart::Number(reason as u64)]);
                }
                (self.up, self.left) = (false, Some(reason));
            }
            return None;
        }
        let bssid = self.bss?.bssid;
        if buf[10..16] != bssid {
            return None; // ほかのネットワークのフレーム（暗号を解こうとしない）
        }
        let mut len = len;
        if buf[1] & frame::PROTECTED != 0 {
            let group = buf[4] & 1 != 0;
            let header = if buf[0] & 0x80 != 0 {
                frame::HEADER_SIZE + 2
            } else {
                frame::HEADER_SIZE
            };
            let key_id = *buf.get(header + 3)? as usize >> 6;
            let key = if group { self.gtk[key_id].as_ref() } else { self.tk.as_ref() }?;
            len = ccmp::decrypt(&mut buf[..len], key)?;
        }
        let data = frame::data(&buf[..len], &bssid)?;
        let ethertype = frame::ethertype(data.payload);
        if ethertype == wpa::ETHERTYPE_EAPOL {
            let mut eapol = [0u8; 512];
            let body = data.payload.get(2..)?;
            let n = body.len().min(eapol.len());
            eapol[..n].copy_from_slice(&body[..n]);
            self.eapol(&eapol[..n], data.protected);
            return None;
        }
        if !self.up || (self.encrypted && !data.protected) {
            return None;
        }
        if data.protected {
            let last = if data.group {
                &mut self.group_pn[data.key_id as usize]
            } else {
                &mut self.last_pn
            };
            if data.pn <= *last {
                return None; // 前に受け取ったフレームの使い回し
            }
            *last = data.pn;
        }
        let out = out?;
        let n = 12 + data.payload.len();
        if n > out.len() {
            return None;
        }
        out[0..6].copy_from_slice(&data.dst);
        out[6..12].copy_from_slice(&data.src);
        out[12..n].copy_from_slice(data.payload);
        self.counts.good_rx += 1;
        Some(n)
    }

    fn eapol(&mut self, eapol: &[u8], protected: bool) {
        let Some(mut supplicant) = self.supplicant.take() else {
            return;
        };
        let random = api::random();
        let mut reply = [0u8; 14 + 256];
        let result = supplicant.receive(eapol, &random, &mut reply[14..]);
        self.supplicant = Some(supplicant);
        let Some(result) = result else {
            return;
        };
        let bssid = self.bss.map(|b| b.bssid).unwrap_or([0; 6]);
        reply[0..6].copy_from_slice(&bssid);
        reply[6..12].copy_from_slice(&self.hw.mac);
        reply[12..14].copy_from_slice(&wpa::ETHERTYPE_EAPOL.to_be_bytes());
        self.send_ethernet(&reply[..14 + result.len], protected && self.tk.is_some());
        if let Some(tk) = result.tk {
            self.finish_tx(); // 4つ目の返事は古い鍵（鍵なし）のまま送る
            self.tk = Some(Aes128::new(&tk));
            (self.encrypted, self.last_pn, self.tx_pn) = (true, 0, 0);
        }
        if let Some(gtk) = result.gtk {
            let index = gtk.index as usize & 3;
            self.gtk[index] = Some(Aes128::new(&gtk.key));
            self.group_pn[index] = gtk.pn;
        }
    }

    // ---- 機器の準備 ----

    // チャンネルを変える。AR5212 は作り直してから合わせる（Linux の速い切り替えは使わない）
    fn tune(&mut self, channel: u8) -> Result<(), &'static [u8]> {
        if self.open {
            self.finish_tx();
            self.hw.stop_rx();
            self.hw.stop_tx();
        }
        self.open = false;
        self.hw.reset(frequency(channel))?;
        self.channel = channel;
        self.init_rx();
        self.open = true;
        self.last_calibrate = api::now();
        Ok(())
    }

    fn start(&mut self) -> Result<(), WifiError> {
        if let Some(pci) = self.pci {
            pci.enable();
            pci.write(0x04, pci.read(0x04) | 1 << 10); // 割り込みは使わない
        }
        Ok(())
    }

    fn close(&mut self) {
        if self.open {
            self.finish_tx();
            self.hw.stop_rx();
            self.hw.stop_tx();
            self.hw.set_rx_filter(0);
        }
        self.open = false;
        (self.joined, self.up, self.encrypted, self.scanning) = (false, false, false, false);
        (self.bss, self.supplicant, self.tk) = (None, None, None);
        self.gtk = [None, None, None, None];
        self.hw.bssid = [0xff; 6];
        self.hw.aid = 0;
    }

    fn listen(&mut self, ssid: &[u8], index: usize) -> Result<(), &'static [u8]> {
        let &(channel, active, dwell) = plan().channels().get(index).ok_or(b"invalid channel".as_slice())?;
        if index == 0 {
            self.ssid[..ssid.len()].copy_from_slice(ssid);
            self.ssid_len = ssid.len();
            self.found = None;
        }
        self.scanning = true;
        self.tune(channel)?;
        if active {
            let frame = unsafe { &mut *(&raw mut TX_FRAME) };
            let len = frame::probe_request(frame, ssid, &self.hw.mac);
            self.send_80211(len, false);
        }
        self.wait(super::super::profiles::dwell(dwell), |_| false);
        self.scanning = false;
        Ok(())
    }
}

impl WifiDevice for Wifi {
    fn joined(&self) -> bool {
        self.joined
    }
    fn power(&mut self) -> Result<(), WifiError> {
        self.start()
    }
    fn shutdown(&mut self) {
        self.close();
    }
    fn discover(&mut self, index: usize, _packet:&mut [u8], ssid: &[u8], secured: bool) -> Result<bool, &'static [u8]> {
        if !ssid.is_empty() {
            self.security = if secured { Security::Wpa2Psk } else { Security::Open };
        }
        self.listen(ssid, index)?;
        Ok(self.found.is_some())
    }
    fn prepare(&mut self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError> {
        let (bss, _) = self.found.ok_or(WifiError::NotFound)?;
        let mac = self.hw.mac;
        self.supplicant = if password.is_empty() {
            None
        } else {
            Some(api::unmasked(|| Supplicant::new(ssid, password, bss.bssid, mac)).ok_or(WifiError::Password)?)
        };
        self.joined = true;
        self.hw.bssid = bss.bssid;
        self.hw.aid = 0;
        self.bss = Some(bss);
        (self.last_pn, self.group_pn, self.left, self.tx_pn) = (0, [0; 4], None, 0);
        Ok(())
    }
    fn link_step(&mut self, step: u8, _data: &[u8]) -> Result<(), &'static [u8]> {
        let bss = self.bss.ok_or(b"no BSS".as_slice())?;
        match step {
            20 => self.tune(bss.channel)?,
            21 => {
                let aid = self.assoc.and_then(Result::ok).ok_or(b"no association".as_slice())?;
                self.hw.aid = aid;
                self.hw.set_bssid(&bss.bssid, aid);
                self.last_seen = api::now();
            }
            _ => return Err(b"invalid link command"),
        }
        Ok(())
    }
    fn request(&mut self, assoc: bool, ms: u64) -> Result<u64, &'static [u8]> {
        let bss = self.bss.ok_or(b"no BSS".as_slice())?;
        let mac = self.hw.mac;

        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        let len = if assoc {
            self.assoc = None;
            frame::assoc_request(frame, &bss, &mac)
        } else {
            self.auth = None;
            frame::auth(frame, &bss.bssid, &mac)
        };
        self.send_80211(len, false);
        let reply = if assoc {
            self.wait(ms, |w| w.assoc.is_some());
            self.assoc.map(|a| a.is_ok())
        } else {
            self.wait(ms, |w| w.auth.is_some());
            self.auth
        };
        Ok(match reply {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        })
    }
    fn handshake(&mut self, ms: u64) -> Result<(), WifiError> {
        if self.supplicant.is_some() {
            self.wait(ms, |w| w.encrypted || w.left.is_some());
            if !self.encrypted {
                let refused = self.supplicant.as_ref().is_some_and(|s| s.started() && !s.done());
                return Err(if refused {
                    WifiError::Password
                } else {
                    WifiError::Device(b"handshake failed")
                });
            }
        }
        Ok(())
    }
    fn online(&mut self) -> Result<(), &'static [u8]> {
        if self.left.is_some() {
            return Err(b"disconnected");
        }
        if let Some(bss) = self.bss {
            api::log(&[LogPart::Text(b"ath5k: connected on channel "), LogPart::Number(bss.channel as u64)]);
        }
        self.up = true;
        Ok(())
    }

    fn disconnect(&mut self) {
        if !self.joined {
            return;
        }
        if self.link_up()
            && let Some(bss) = self.bss
        {
            let frame = unsafe { &mut *(&raw mut TX_FRAME) };
            let mac = self.hw.mac;
            let len = frame::deauth(frame, &bss.bssid, &mac);
            self.send_80211(len, false);
            self.finish_tx();
        }
        self.close();
    }
}

impl NetDevice for Wifi {
    fn mac(&self) -> Mac {
        self.hw.mac
    }

    fn link_up(&self) -> bool {
        self.up && api::now().saturating_sub(self.last_seen) < BEACON_LOSS_MS
    }

    fn take_frame_counts(&self) -> FrameCounts {
        let device = unsafe { &mut *(&raw mut DEVICE) };
        let counts = FrameCounts {
            good_tx: device.counts.good_tx,
            good_rx: device.counts.good_rx,
        };
        device.counts = FrameCounts { good_tx: 0, good_rx: 0 };
        counts
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        self.up && self.send_ethernet(frame, self.encrypted)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        if self.up && api::now() - self.last_calibrate >= CALIBRATE_MS {
            self.last_calibrate = api::now();
            self.hw.calibrate();
        }
        self.poll(Some(buf))
    }
}
