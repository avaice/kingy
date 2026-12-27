// Intel の無線LAN（AX200）
//   ファームウェアは system/firmware/iwlwifi-cc-a0-77.ucode に置く
//   つなげるのは WPA2-PSK（CCMP）とパスワードのないネットワーク。速さは 11a/b/g のレートまで

mod cmd;
mod trans;

use crate::js_driver::radio::api::{self, LogPart};
use api::{NetDevice, WifiDevice};
use core::marker::PhantomPinned;
use driver::{FrameCounts, Network, Pci, WifiError};
use trans::{Packet, Trans};
use wifi::Mac;
use wifi::frame::{self, Bss, Security};
use wifi::ucode::Ucode;
use wifi::wpa::{self, Supplicant};

use super::plan;
const FIRMWARE_PAGES: usize = 512; // 2MB まで

const MGMT_QUEUE_SIZE: usize = 16;
const DATA_QUEUE_SIZE: usize = 64;
const FRAME_SIZE: usize = 2400;

// TX_CMD の flags
const TX_CMD_RATE: u32 = 1 << 0;
const TX_ENCRYPT_DIS: u32 = 1 << 1;
const TX_HIGH_PRI: u32 = 1 << 2;

// 受け取ったフレームの状態
const RX_CRC_OK: u32 = 1 << 0;
const RX_OVERRUN_OK: u32 = 1 << 1;
const RX_MIC_OK: u32 = 1 << 6;
const RX_SEC_MASK: u32 = 0x700;
const RX_SEC_CCM: u32 = 0x200;
const RX_PAD: u8 = 0x20;
const RX_DESC_SIZE: usize = 48;

// 使えるチャンネルの返事（MCC_UPDATE）に並ぶ順
const CHANNELS: usize = 51;

static mut DEVICE: Wifi = Wifi::new();
static mut RX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];
static mut TX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];

pub(super) fn bind(pci: Pci, name: &'static [u8]) -> Option<()> {
    let regs = api::map_mmio(pci.bar0(), trans::REGS_SIZE)?;
    let device = unsafe { &mut *(&raw mut DEVICE) };
    (device.pci, device.regs) = (Some(pci), regs);
    api::register_wifi(71, device, name);
    Some(())
}

struct Wifi {
    pci: Option<Pci>,
    regs: usize,
    open: bool,    // ファームウェアが動いている
    checked: bool, // 命令の版の違いをログに書いた
    joined: bool,  // ネットワークにつなぎ始めた。別のネットワークに移るには、ファームウェアから動かし直す
    trans: Trans,
    mac: Mac,
    chains: u8,
    rates: [u32; 2], // つなぐまで使うレート（2.4GHz、5GHz）
    channels: [u8; CHANNELS],
    channel_count: usize,
    wide_channels: bool, // PHY_CONTEXT のチャンネルの番号が 32bit
    sequence: u16,       // 送るフレームの通し番号
    waiting: Option<u16>,
    caps: [u32; 4],
    versions: u32,
    nvm: [u8; 256],
    response: [u8; 256],
    responded: Option<bool>, // 断られたら false
    alive: Option<u16>,
    last_command: (u8, u8),
    error_tables: [u32; 2], // ファームウェアが異常の記録を書く番地（UMAC、LMAC）
    reported: bool,         // その記録をログに書いた
    init_done: bool,
    scan_done: bool,
    session: bool,
    session_until: u64, // この時刻までに始めれば、チャンネルに留まっている間に返事が届く
    ssid: [u8; 32],
    ssid_len: usize,    // 0 なら、まわりのネットワークを全部探している
    security: Security, // 探しているネットワークの暗号
    found: Option<(Bss, i32)>,
    bss: Option<Bss>,
    auth: Option<bool>,
    assoc: Option<Result<u16, u16>>,
    supplicant: Option<Supplicant>,
    encrypted: bool, // 鍵が入った
    up: bool,
    last_pn: u64,
    group_pn: [u64; 4], // グループ鍵の番号ごと
    missed: bool,       // アクセスポイントのビーコンが届かなくなった
    left: Option<u16>,  // アクセスポイントに切られた理由
    counts: FrameCounts,
    // つながっている間は、専用のタスクの wait の途中でタイマー割り込みが recv を呼ぶ。
    // 待っている間に中身が変わることをコンパイラに伝える（&mut が他から書き換えられないと仮定されなくなる）
    _shared: PhantomPinned,
}

impl Wifi {
    const fn new() -> Wifi {
        Wifi {
            pci: None,
            regs: 0,
            open: false,
            checked: false,
            joined: false,
            trans: Trans::new(),
            mac: [0; 6],
            chains: 3,
            rates: [0; 2],
            channels: [0; CHANNELS],
            channel_count: 0,
            wide_channels: false,
            sequence: 0,
            waiting: None,
            caps: [0; 4],
            versions: 0,
            nvm: [0; 256],
            response: [0; 256],
            responded: None,
            alive: None,
            last_command: (0, 0),
            error_tables: [0; 2],
            reported: false,
            init_done: false,
            scan_done: true,
            session: false,
            session_until: 0,
            ssid: [0; 32],
            ssid_len: 0,
            security: Security::Open,
            found: None,
            bss: None,
            auth: None,
            assoc: None,
            supplicant: None,
            encrypted: false,
            up: false,
            last_pn: 0,
            group_pn: [0; 4],
            missed: false,
            left: None,
            counts: FrameCounts { good_tx: 0, good_rx: 0 },
            _shared: PhantomPinned,
        }
    }

    // 届いたものを全部処理する
    fn pump(&mut self) {
        while let Some(packet) = self.trans.next() {
            self.handle(&packet, None);
        }
    }

    // done が true になるまで待つ（ms ミリ秒まで）。つながっている間は、recv を呼ぶタイマー割り込みが届いたものを処理する
    fn wait(&mut self, ms: u64, done: impl Fn(&Wifi) -> bool) -> bool {
        let end = api::now() + ms;
        loop {
            if !self.up {
                self.pump();
            }
            if done(self) {
                return true;
            }
            if self.trans.crashed() {
                self.report();
                return false;
            }
            if api::now() >= end {
                return false;
            }
            api::rest();
        }
    }

    // ファームウェアの異常をログに書く
    fn report(&mut self) {
        if core::mem::replace(&mut self.reported, true) {
            return;
        }
        let (group, id) = self.last_command;
        api::log(&[
            LogPart::Text(b"wifi: firmware error after command "),
            LogPart::Hex((group as u64) << 8 | id as u64),
        ]);
        let write = |name: &[u8], error: u32, data: &[u32], command: u32| {
            api::log(&[
                LogPart::Text(name),
                LogPart::Hex(error as u64),
                LogPart::Text(b" data "),
                LogPart::Hex(data[0] as u64),
                LogPart::Text(b" "),
                LogPart::Hex(data[1] as u64),
                LogPart::Text(b" "),
                LogPart::Hex(data[2] as u64),
                LogPart::Text(b" command "),
                LogPart::Hex(command as u64),
            ]);
        };
        if let Some(table) = self.trans.read_memory::<14>(self.error_tables[0]) {
            write(b"wifi: umac error ", table[1], &table[6..9], table[13]);
        }
        if let Some(table) = self.trans.read_memory::<30>(self.error_tables[1]) {
            write(b"wifi: lmac error ", table[1], &table[7..10], table[29]);
        }
    }

    // ファームウェアを読み込んで動かす。もう動いていれば何もしない
    fn open(&mut self) -> Result<(), WifiError> {
        if self.open && !self.trans.crashed() {
            return Ok(());
        }
        self.close();
        if let Some(pci) = self.pci {
            pci.enable();
            pci.write(0x04, pci.read(0x04) | 1 << 10); // 割り込みは使わない
        }
        let file = api::alloc_dma_pages(FIRMWARE_PAGES).ok_or(WifiError::Device(b"out of memory"))?;
        let buf = unsafe { core::slice::from_raw_parts_mut(file as *mut u8, FIRMWARE_PAGES * 4096) };
        let result = match api::read_file(plan().firmware(), buf) {
            Some(len) => self.boot(&buf[..len]).map_err(WifiError::Device),
            None => Err(WifiError::NoFirmware),
        };
        api::free_dma_pages(file, FIRMWARE_PAGES);

        if result.is_err() {
            self.close();
        }
        result
    }

    #[inline(never)] // Ucode は大きいので、後の処理のスタックに残さない
    fn boot(&mut self, file: &[u8]) -> Result<(), &'static [u8]> {
        self.bring_up(&Ucode::parse(file).ok_or(b"bad firmware".as_slice())?)
    }

    // 機器を止めて、はじめの状態に戻す
    fn close(&mut self) {
        if self.trans.crashed() {
            self.report();
        }
        self.trans.stop();
        if let Some(pci) = self.pci {
            pci.disable_bus_master();
        }
        self.trans.free();
        (self.open, self.joined, self.up, self.encrypted) = (false, false, false, false);
        (self.waiting, self.alive, self.init_done, self.reported) = (None, None, false, false);
        self.error_tables = [0; 2];
        (self.bss, self.supplicant) = (None, None);
    }

    // 命令を送って、返事（response）を待つ
    fn command(&mut self, id: (u8, u8), data: &[u8]) -> Result<(), &'static [u8]> {
        self.last_command = id;
        let seq = self.trans.send_cmd(id.0, id.1, data).ok_or(b"command too long".as_slice())?;
        self.waiting = Some(seq);
        self.responded = None;
        self.wait(2000, |w| w.responded.is_some());
        self.waiting = None;
        if self.trans.crashed() {
            return Err(b"firmware error");
        }
        match self.responded {
            Some(true) => Ok(()),
            Some(false) => Err(b"command refused"),
            None => Err(b"no response"),
        }
    }

    fn bring_up(&mut self, ucode: &Ucode) -> Result<(), &'static [u8]> {
        // 命令の形が違うと動かないので、違いが分かるようにする
        for ((group, id), version) in cmd::VERSIONS {
            let actual = ucode.cmd_version(group, id).unwrap_or(1); // 表にない命令は 1 版（Linux と同じ）
            if actual != version && !self.checked {
                api::log(&[
                    LogPart::Text(b"wifi: firmware command "),
                    LogPart::Number(group as u64),
                    LogPart::Text(b"/"),
                    LogPart::Number(id as u64),
                    LogPart::Text(b" version "),
                    LogPart::Number(actual as u64),
                ]);
            }
        }
        if !self.checked {
            let [a, b, c, d] = ucode.capa().map(|word| LogPart::Hex(word as u64));
            let space = || LogPart::Text(b" ");
            api::log(&[
                LogPart::Text(b"wifi: firmware capabilities "),
                a,
                space(),
                b,
                space(),
                c,
                space(),
                d,
            ]);
        }
        self.checked = true;
        if !ucode.has_capa(110) {
            return Err(b"unsupported firmware"); // MAC_CONFIG や LINK_CONFIG がない
        }
        self.caps = ucode.capa();
        self.versions = ucode.cmd_version(0, cmd::TX_CMD.1).unwrap_or(0) as u32
            | (ucode.notif_version(cmd::MCC_UPDATE.0, cmd::MCC_UPDATE.1).unwrap_or(0) as u32) << 8
            | (ucode.cmd_version(cmd::SCAN_CFG.0, cmd::SCAN_CFG.1).unwrap_or(0) as u32) << 16
            | (ucode.has_api(48) as u32) << 24
            | (ucode.has_api(9) as u32) << 25;
        self.trans.start(self.regs, ucode)?;
        if !self.wait(1000, |w| w.alive.is_some()) || self.alive != Some(0xCAFE) {
            return Err(b"firmware did not report alive");
        }
        self.trans.free_images();
        self.mac = self.trans.mac();
        self.chains = ucode.tx_chains() & 3;
        if self.chains == 0 {
            self.chains = 3;
        }

        Ok(())
    }
    fn firmware_step(&mut self, op: u64, arg: u64) -> Result<u64, &'static [u8]> {
        match op {
            40 => return Ok((self.open && !self.trans.crashed()) as u64),
            41 => return Ok(self.versions as u64),
            42 if arg < 4 => return Ok(self.caps[arg as usize] as u64),
            43 => self.rates = [arg as u16 as u32, (arg >> 16) as u16 as u32],
            44 => self.command(cmd::INIT_EXTENDED_CFG, &cmd::init_extended().0)?,
            45 => {
                self.command(cmd::NVM_ACCESS_COMPLETE, &[0; 4])?;
                if !self.wait(2000, |w| w.init_done) {
                    return Err(b"firmware init did not complete");
                }
            }
            46 => {
                self.command(cmd::NVM_GET_INFO, &[0; 4])?;
                self.nvm = self.response;
                return Ok(self.nvm[20] as u64);
            }
            47 => {
                for command in plan().commands() {
                    if command
                        .requires
                        .iter()
                        .all(|&bit| bit == 0 || self.caps.get(bit as usize / 32).is_some_and(|v| v & (1 << (bit % 32)) != 0))
                    {
                        let mut bytes = command.bytes;
                        if command.antenna {
                            bytes[0] = self.chains;
                        }
                        self.command(command.id, &bytes[..command.len])?;
                    }
                }
            }
            48 => self.command(cmd::MCC_UPDATE, &cmd::mcc_update(arg != 0).0)?,
            49 => {
                let table = if arg & 65536 != 0 { &self.response } else { &self.nvm };
                let offset = arg as u8 as usize;
                let stride = (arg >> 8) as u8 as usize;
                self.wide_channels = arg & 131072 != 0;
                self.channel_count = 0;
                for i in 0..CHANNELS {
                    if table.get(offset + i * stride).ok_or(b"invalid channel table".as_slice())? & 1 != 0 {
                        self.channels[self.channel_count] = plan().channels()[i].0;
                        self.channel_count += 1;
                    }
                }
                if self.channel_count == 0 {
                    return Err(b"no usable channels");
                }
            }
            50 => {
                self.command(cmd::SCAN_CFG, &cmd::scan_cfg(self.chains, arg as u8).0)?;
                self.open = true;
            }
            _ => return Err(b"bad firmware operation"),
        }
        Ok(0)
    }

    // ssid を探す。空なら、まわりのネットワークを全部探す
    fn search(&mut self, ssid: &[u8], packet: &mut [u8]) -> Result<(), &'static [u8]> {
        self.ssid[..ssid.len()].copy_from_slice(ssid);
        self.ssid_len = ssid.len();
        self.found = None;
        self.scan_done = false;
        packet[626..632].copy_from_slice(&self.mac);
        packet[1133] = ssid.len() as u8;
        packet[1134..1134+ssid.len()].copy_from_slice(ssid);
        self.command(cmd::SCAN_REQ_UMAC, packet)?;
        let done = self.wait(super::super::profiles::timeout(), |w| w.scan_done);
        self.scan_done = true;
        if done { Ok(()) } else { Err(b"scan did not finish") }
    }

    // 見つけたネットワークにつなぐ
    // 認証中は AP のチャンネルを維持する。
    fn protect(&mut self) -> Result<(), &'static [u8]> {
        if api::now() < self.session_until {
            return Ok(());
        }
        self.session = false;
        self.command(cmd::SESSION_PROTECTION, &cmd::session_protection().0)?;
        self.wait(1000, |w| w.session);
        self.session_until = api::now() + 400; // 約 920ms 留まる。返事は 500ms まで待つ
        Ok(())
    }

    fn add_queue(&mut self, tid: u8, size: usize) -> Result<trans::Queue, &'static [u8]> {
        let mut queue = self.trans.alloc_tx(size).ok_or(b"out of memory".as_slice())?;
        self.command(cmd::SCD_QUEUE_CONFIG, &cmd::queue_config(tid, size, queue.bc(), queue.tfds()).0)?;
        let response = &self.response;
        queue.id = u16::from_le_bytes([response[0], response[1]]);
        queue.set_pointer(u16::from_le_bytes([response[4], response[5]]) as usize);
        Ok(queue)
    }

    // 802.11 のフレーム（ヘッダは 24byte）を送る
    fn send_80211(&mut self, frame: &[u8], mgmt: bool, encrypt: bool) -> bool {
        let Some(bss) = self.bss else {
            return false;
        };
        let mut header = [0u8; 4 + 20 + frame::HEADER_SIZE];
        header[0] = cmd::TX_CMD.1;
        let fixed_rate = !self.up; // つなぐまでは基本レートで送る。つないだ後はファームウェアが選ぶ
        let mut flags = if encrypt { 0 } else { TX_ENCRYPT_DIS };
        if fixed_rate {
            flags |= TX_CMD_RATE | TX_HIGH_PRI;
        }
        let rate: u32 = if fixed_rate { self.rates[(bss.channel > 14) as usize] } else { 0 };
        header[4..6].copy_from_slice(&(frame.len() as u16).to_le_bytes());
        header[6..8].copy_from_slice(&(((frame::HEADER_SIZE / 2) << 8) as u16).to_le_bytes());
        header[8..12].copy_from_slice(&flags.to_le_bytes());
        header[20..24].copy_from_slice(&rate.to_le_bytes());
        header[24..].copy_from_slice(&frame[..frame::HEADER_SIZE]);
        header[46..48].copy_from_slice(&(self.sequence << 4).to_le_bytes());
        self.sequence = self.sequence.wrapping_add(1);
        self.trans.send_frame(mgmt, &header, &frame[frame::HEADER_SIZE..], frame.len())
    }

    // Ethernet のフレームをアクセスポイントに送る
    fn send_ethernet(&mut self, eth: &[u8], encrypt: bool) -> bool {
        let Some(bss) = self.bss else {
            return false;
        };
        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        let Some(len) = frame::from_ethernet(frame, eth, &bss.bssid, encrypt) else {
            return false;
        };
        self.send_80211(&frame[..len], false, encrypt)
    }

    // 届いたものを処理する。データのフレームを out に Ethernet の形で書いたら、その長さ
    fn handle(&mut self, packet: &Packet, out: Option<&mut [u8]>) -> Option<usize> {
        let id = (if packet.group == 1 { 0 } else { packet.group }, packet.cmd); // TX_CMD は、返事でも知らせの印が付くことがある
        let data = packet.data;
        if id == cmd::TX_CMD {
            self.tx_done(data);
            return None;
        }
        if packet.is_response() && self.waiting == Some(packet.seq) {
            let len = data.len().min(self.response.len());
            self.response = [0; 256];
            self.response[..len].copy_from_slice(&data[..len]);
            self.responded = Some(packet.group & 0x40 == 0);
            return None;
        }
        match id {
            cmd::ALIVE if data.len() >= 2 => {
                let word = |at: usize| data.get(at..at + 4).map_or(0, |word| u32::from_le_bytes(word.try_into().unwrap()));
                self.error_tables = [word(108) & 0x3FFF_FFFF, word(20)];
                self.alive = Some(u16::from_le_bytes([data[0], data[1]]));
            }
            cmd::INIT_COMPLETE => self.init_done = true,
            cmd::SCAN_COMPLETE => self.scan_done = true,
            cmd::SESSION_PROTECTION_NOTIF if data.len() >= 12 => self.session |= data[4] != 0 && data[8] != 0,
            cmd::MISSED_BEACONS if data.len() >= 8 => {
                self.missed |= u32::from_le_bytes([data[4], data[5], data[6], data[7]]) > 19; // 何も届かないまま続けて落とした数
            }
            cmd::RX_MPDU => return self.rx_mpdu(data, out),
            _ => {}
        }
        None
    }

    fn tx_done(&mut self, data: &[u8]) {
        if data.len() < 44 {
            return;
        }
        let count = data[0] as usize;
        let queue = u16::from_le_bytes([data[36], data[37]]);
        let status = u16::from_le_bytes([data[40], data[41]]);
        if status & 0xFF == 1 {
            self.counts.good_tx += 1;
        }
        let at = 40 + count.max(1) * 4;
        let Some(ssn) = data.get(at..at + 4) else {
            return;
        };
        let ssn = u32::from_le_bytes(ssn.try_into().unwrap()) as usize & 0xFFF;
        for q in [&mut self.trans.mgmt, &mut self.trans.data] {
            if q.ready() && q.id == queue {
                q.reclaim(ssn);
            }
        }
    }

    // 受け取った 802.11 のフレーム
    fn rx_mpdu(&mut self, data: &[u8], out: Option<&mut [u8]>) -> Option<usize> {
        let desc = data.get(..RX_DESC_SIZE)?;
        let len = u16::from_le_bytes([desc[0], desc[1]]) as usize;
        let status = u32::from_le_bytes(desc[12..16].try_into().unwrap());
        if status & (RX_CRC_OK | RX_OVERRUN_OK) != RX_CRC_OK | RX_OVERRUN_OK {
            return None;
        }
        let raw = data.get(RX_DESC_SIZE..RX_DESC_SIZE + len)?;
        if raw.len() < frame::HEADER_SIZE {
            return None;
        }
        // ヘッダの長さ（QoS のデータは 2byte 多い）
        let mut header = frame::HEADER_SIZE;
        if raw[0] & 0x0C == 0x08 && raw[0] & 0x80 != 0 {
            header += 2;
        }
        let protected = raw[1] & frame::PROTECTED != 0;
        let mut crypt = 0;
        if protected {
            if status & RX_SEC_MASK != RX_SEC_CCM || status & RX_MIC_OK == 0 {
                return None; // 復号できなかった
            }
            crypt = frame::CCMP_HEADER_SIZE;
        }
        let pad = if desc[3] & RX_PAD != 0 { 2 } else { 0 };
        let mic_crc = ((desc[2] as usize & 0xF0) >> 4) << 1;
        let keep = header + crypt;
        let end = len.checked_sub(mic_crc)?;
        if end < keep + pad || end - pad > FRAME_SIZE {
            return None;
        }
        // 詰め物（pad）を取り除いて写す
        let buf = unsafe { &mut *(&raw mut RX_FRAME) };
        buf[..keep].copy_from_slice(&raw[..keep]);
        buf[keep..end - pad].copy_from_slice(&raw[keep + pad..end]);
        let frame = &buf[..end - pad];
        // 強さ（-dBm）。0 は測れなかった
        let energy = |e: u8| if e == 0 { u8::MAX } else { e };
        let signal = -(energy(desc[32]).min(energy(desc[33])) as i32);
        self.rx_frame(frame, desc[34], signal, out)
    }

    fn rx_frame(&mut self, frame: &[u8], channel: u8, signal: i32, out: Option<&mut [u8]>) -> Option<usize> {
        if frame[0] & 0x0C == 0 {
            // 管理のフレーム
            if !self.scan_done
                && let Some(bss) = frame::parse_beacon(frame, channel)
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
                    api::log(&[LogPart::Text(b"wifi: disconnected, reason "), LogPart::Number(reason as u64)]);
                }
                (self.up, self.left) = (false, Some(reason));
            }
            return None;
        }
        let bssid = self.bss?.bssid;
        let data = frame::data(frame, &bssid)?;
        let ethertype = frame::ethertype(data.payload);
        if ethertype == wpa::ETHERTYPE_EAPOL {
            self.eapol(&data.payload[2..], data.protected);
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
        let len = 12 + data.payload.len();
        if len > out.len() {
            return None;
        }
        out[0..6].copy_from_slice(&data.dst);
        out[6..12].copy_from_slice(&data.src);
        out[12..len].copy_from_slice(data.payload);
        self.counts.good_rx += 1;
        Some(len)
    }

    // 鍵の交換のメッセージ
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
        reply[6..12].copy_from_slice(&self.mac);
        reply[12..14].copy_from_slice(&wpa::ETHERTYPE_EAPOL.to_be_bytes());
        // 返事は、届いたものに合わせて今の鍵で送ってから、新しい鍵を入れる
        self.send_ethernet(&reply[..14 + result.len], protected);
        if let Some(tk) = result.tk {
            if self.encrypted {
                self.set_key(None, 0, false);
            }
            self.set_key(Some(&tk), 0, false);
            self.encrypted = true;
            self.last_pn = 0;
        }
        if let Some(gtk) = result.gtk {
            self.set_key(Some(&gtk.key), gtk.index, true);
            self.group_pn[gtk.index as usize] = gtk.pn;
        }
    }

    // 鍵を機器に入れる。key がなければ取り除く（返事は待たない。待つと受信の処理の中で入れ子になる）
    fn set_key(&mut self, key: Option<&[u8; 16]>, index: u8, group: bool) {
        let (group_id, id) = cmd::SEC_KEY;
        self.trans.send_cmd(group_id, id, &cmd::sec_key(key, index, group).0);
    }
}

impl WifiDevice for Wifi {
    fn joined(&self) -> bool {
        self.joined
    }
    fn firmware(&mut self, op: u64, arg: u64) -> Result<u64, &'static [u8]> {
        self.firmware_step(op, arg)
    }
    fn power(&mut self) -> Result<(), WifiError> {
        self.open()
    }
    fn shutdown(&mut self) {
        self.close();
    }
    fn scan_channels(&self, index: usize) -> Option<u32> {
        let mut word = [0;4];
        for (dst,src) in word.iter_mut().zip(self.channels[..self.channel_count].iter().skip(index)) {
            *dst = *src;
        }
        Some(u32::from_le_bytes(word))
    }
    fn discover(&mut self, size: usize, packet: &mut [u8], ssid: &[u8], secured: bool) -> Result<bool, &'static [u8]> {
        if size != 1940 || packet.len() < size || ssid.len()>32 || self.channel_count == 0
            || packet[45] as usize != self.channel_count
            || self.channels[..self.channel_count].iter().enumerate().any(|(i,&ch)| {
                packet[52+i*8] != ch || packet[53+i*8] != u8::from(ch<=14)
            }) {
            return Err(b"invalid scan request");
        }
        if !ssid.is_empty() {
            self.security = if secured { Security::Wpa2Psk } else { Security::Open };
        }
        self.search(ssid, &mut packet[..size])?;
        Ok(self.found.is_some())
    }
    fn prepare(&mut self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError> {
        let (bss, _) = self.found.ok_or(WifiError::NotFound)?;
        let mac = self.mac;
        self.supplicant = if password.is_empty() {
            None
        } else {
            Some(api::unmasked(|| Supplicant::new(ssid, password, bss.bssid, mac)).ok_or(WifiError::Password)?)
        };
        self.joined = true;
        self.bss = Some(bss);
        (self.last_pn, self.group_pn, self.missed, self.left, self.session_until) = (0, [0; 4], false, None, 0);

        Ok(())
    }
    fn link_info(&self, field:u64) -> Option<u32> {
        let bss = self.bss?;
        let low = |m: Mac| u32::from_le_bytes([m[0],m[1],m[2],m[3]]);
        let high = |m: Mac| u16::from_le_bytes([m[4],m[5]]) as u32;
        Some(match field {
            0 => bss.channel as u32 | (self.chains as u32)<<8 | (self.wide_channels as u32)<<16
                | (bss.short_preamble() as u32)<<17 | (bss.short_slot() as u32)<<18,
            1 => self.assoc.and_then(Result::ok).unwrap_or(0) as u32,
            2 => low(self.mac),
            3 => high(self.mac),
            4 => low(bss.bssid),
            5 => high(bss.bssid),
            6 => bss.beacon_interval as u32 | (bss.dtim_period as u32)<<16,
            7..=9 => {
                let i = (field as usize - 7)*4;
                u32::from_le_bytes(bss.basic_rates[i..i+4].try_into().ok()?)
            }
            _ => return None,
        })
    }
    fn link_step(&mut self, step: u8, data: &[u8]) -> Result<(), &'static [u8]> {
        if self.bss.is_none() { return Err(b"no BSS"); }
        // 許可する命令と長さを限定する。キューの物理アドレスは JS に渡さない。
        let id = match (step,data.len()) {
            (20|31,52) => cmd::MAC_CONFIG,
            (21,60) => cmd::BEACON_FILTER,
            (22|25|26|32,208) => cmd::LINK_CONFIG,
            (23,32) => cmd::PHY_CONTEXT,
            (24,32) => cmd::RLC_CONFIG,
            (27|30,96) => cmd::STA_CONFIG,
            (28,0) => {
                self.trans.mgmt = self.add_queue(cmd::MGMT_TID, MGMT_QUEUE_SIZE)?;
                return Ok(());
            }
            (29,0) => {
                self.trans.data = self.add_queue(0, DATA_QUEUE_SIZE)?;
                return Ok(());
            }
            (33,12) => cmd::MCAST_FILTER,
            (34,40) => cmd::MAC_POWER_TABLE,
            (35,28) => cmd::TLC_MNG_CONFIG,
            _ => return Err(b"invalid link command"),
        };
        self.command(id,data)
    }
    fn request(&mut self, assoc: bool, ms: u64) -> Result<u64, &'static [u8]> {
        let bss = self.bss.ok_or(b"no BSS".as_slice())?;
        let mac = self.mac;
        self.protect()?;
        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        let len = if assoc {
            self.assoc = None;
            frame::assoc_request(frame, &bss, &mac)
        } else {
            self.auth = None;
            frame::auth(frame, &bss.bssid, &mac)
        };
        self.send_80211(&frame[..len], true, false);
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
                let refused = !self.trans.crashed() && self.supplicant.as_ref().is_some_and(|s| s.started() && !s.done());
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
            let len = frame::deauth(frame, &bss.bssid, &self.mac);
            self.send_80211(&frame[..len], true, false);
            self.wait(20, |_| false); // 送り終わるまで
        }
        self.close();
    }
}

impl NetDevice for Wifi {
    fn mac(&self) -> Mac {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.up && !self.missed && !self.trans.crashed()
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
        loop {
            let packet = self.trans.next()?;
            if let Some(len) = self.handle(&packet, Some(buf)) {
                return Some(len);
            }
        }
    }
}
