// AR5212 の MAC と DMA。Linux の ath5k（ISC ライセンス）の手順をもとにしている
//   Copyright (c) 2004-2007 Reyk Floeter <reyk@openbsd.org>
//   Copyright (c) 2006-2009 Nick Kossifidis <mickflemm@gmail.com>
//   Copyright (c) 2007-2008 Jiri Slaby <jirislaby@gmail.com>
//   Permission to use, copy, modify, and distribute this software for any
//   purpose with or without fee is hereby granted, provided that the above
//   copyright notice and this permission notice appear in all copies.
use crate::eeprom::Eeprom;
use crate::regs as r;
use crate::tables;
use driver::api;

#[derive(Clone, Copy, PartialEq)]
pub enum Radio {
    Rf5111,
    Rf5112,
}

// 動かし方（initvals と EEPROM の列の番号）
pub const MODE_11B: usize = 1;
pub const MODE_11G: usize = 2;

pub const SREV_AR5213A: u32 = 0x59;
pub const SREV_RAD_5112A: u32 = 0x35;
pub const PHY_5212A: u32 = 0x42;
pub const PHY_5212B: u32 = 0x43;

pub struct Hw {
    pub regs: usize,
    pub srev: u32,
    pub phy_rev: u32,
    pub radio: Radio,
    pub rad_rev: u32, // 無線部の版（5GHz 側で読んだもの）
    pub ee: Eeprom,
    pub mode: usize,
    pub rfb: [u32; 64],
    pub rfb_len: usize,
    pub rf_offset: [usize; 8],
    pub nf_hist: [i16; 8],
    pub nf_at: usize,
    pub noise_floor: i16,
    pub txp_offset: i16,
    pub txp_table: [u8; 64],
    pub tmp_l: [[u8; 64]; 2],
    pub tmp_r: [[u8; 64]; 2],
    pub txp_min_idx: i16,
    pub txp_max_pwr: i16,
    pub txp_min_pwr: i16,
    pub rate_power: [i16; 16],
    pub mac: [u8; 6],
    pub bssid: [u8; 6],
    pub aid: u16,
}

pub fn sm(value: u32, mask: u32, shift: u32) -> u32 {
    (value << shift) & mask
}

pub fn ms(value: u32, mask: u32, shift: u32) -> u32 {
    (value & mask) >> shift
}

pub fn bitswap(value: u32, bits: u32) -> u32 {
    (0..bits).fold(0, |acc, i| (acc << 1) | ((value >> i) & 1))
}

impl Hw {
    pub const fn new() -> Hw {
        Hw {
            regs: 0,
            srev: 0,
            phy_rev: 0,
            radio: Radio::Rf5111,
            rad_rev: 0,
            ee: Eeprom::new(),
            mode: MODE_11G,
            rfb: [0; 64],
            rfb_len: 0,
            rf_offset: [0; 8],
            nf_hist: [-95; 8],
            nf_at: 0,
            noise_floor: -95,
            txp_offset: 0,
            txp_table: [0; 64],
            tmp_l: [[0; 64]; 2],
            tmp_r: [[0; 64]; 2],
            txp_min_idx: 0,
            txp_max_pwr: 0,
            txp_min_pwr: 0,
            rate_power: [0; 16],
            mac: [0; 6],
            bssid: [0xff; 6],
            aid: 0,
        }
    }

    pub fn read(&self, reg: u32) -> u32 {
        unsafe { core::ptr::read_volatile((self.regs + reg as usize) as *const u32) }
    }

    pub fn write(&self, reg: u32, value: u32) {
        unsafe { core::ptr::write_volatile((self.regs + reg as usize) as *mut u32, value) }
    }

    pub fn set_bits(&self, reg: u32, bits: u32) {
        self.write(reg, self.read(reg) | bits);
    }

    pub fn clear_bits(&self, reg: u32, bits: u32) {
        self.write(reg, self.read(reg) & !bits);
    }

    pub fn write_bits(&self, reg: u32, mask: u32, shift: u32, value: u32) {
        self.write(reg, (self.read(reg) & !mask) | sm(value, mask, shift));
    }

    // reg の mask の部分が value になるまで待つ
    pub fn wait_for(&self, reg: u32, mask: u32, value: u32) -> bool {
        for _ in 0..20000 {
            if self.read(reg) & mask == value {
                return true;
            }
            api::delay_us(15);
        }
        false
    }

    pub fn phy(n: u32) -> u32 {
        r::PHY_BASE + (n << 2)
    }

    // 起こす（眠っていたら）
    fn awake(&self) -> bool {
        let staid = self.read(r::STA_ID1) & !r::STA_ID1_PWR_SV;
        let mut data = self.read(r::SLEEP_CTL);
        data = if data & 0xffc0_0000 != 0 { 0 } else { data & !r::SLEEP_CTL_SLE };
        self.write(r::SLEEP_CTL, data | r::SLEEP_CTL_SLE_WAKE);
        api::delay_us(15);
        let mut ok = false;
        for _ in 0..200 {
            if self.read(r::PCICFG) & r::PCICFG_SPWR_DN == 0 {
                ok = true;
                break;
            }
            api::delay_us(50);
            self.write(r::SLEEP_CTL, data | r::SLEEP_CTL_SLE_WAKE);
        }
        self.write(r::STA_ID1, staid);
        ok
    }

    fn nic_reset(&self, value: u32) -> bool {
        self.read(r::RXDP);
        self.write(r::RESET_CTL, value);
        api::delay_us(15);
        let value = value & (r::RESET_CTL_PCU | r::RESET_CTL_BASEBAND);
        let mask = r::RESET_CTL_PCU | r::RESET_CTL_BASEBAND;
        let ok = self.wait_for(r::RESET_CTL, if value == 0 { 0xffff_ffff } else { mask }, value);
        if value & r::RESET_CTL_PCU == 0 {
            self.write(r::CFG, 0);
        }
        ok
    }

    // 起こして、全体を初期化し直す。channel があれば、その周波数の時計に合わせる
    fn wakeup(&self, channel: Option<u32>) -> Result<(), &'static [u8]> {
        if !self.awake() {
            return Err(b"could not wake the chip");
        }
        if !self.nic_reset(r::RESET_CTL_PCU | r::RESET_CTL_BASEBAND | r::RESET_CTL_PCI) {
            return Err(b"reset timed out");
        }
        if !self.awake() {
            return Err(b"could not wake the chip");
        }
        if !self.nic_reset(0) {
            return Err(b"reset timed out");
        }
        if channel.is_none() {
            return Ok(());
        }
        let (mut mode, mut clock) = match self.radio {
            Radio::Rf5112 => (r::PHY_MODE_RAD_RF5112, r::PHY_PLL_RF5112),
            Radio::Rf5111 => (0, 0),
        };
        mode |= r::PHY_MODE_FREQ_2GHZ;
        clock |= r::PHY_PLL_44MHZ;
        mode |= if self.mode == MODE_11B { r::PHY_MODE_MOD_CCK } else { r::PHY_MODE_MOD_DYN };
        if self.read(r::PHY_PLL) != clock {
            self.write(r::PHY_PLL, clock);
            api::delay_us(300);
        }
        self.write(r::PHY_MODE, mode);
        self.write(r::PHY_TURBO, 0);
        Ok(())
    }

    // 無線部の版を読む
    fn radio_revision(&self, shift: u32) -> u32 {
        self.write(Hw::phy(0), shift);
        api::delay_us(2000);
        self.write(Hw::phy(0x34), 0x0000_1c16);
        for _ in 0..8 {
            self.write(Hw::phy(0x20), 0x0001_0000);
        }
        let srev = (self.read(Hw::phy(0x100)) >> 24) & 0xff;
        let rev = bitswap(((srev & 0xf0) >> 4) | ((srev & 0x0f) << 4), 8);
        self.write(Hw::phy(0), r::PHY_SHIFT_5GHZ);
        rev
    }

    // 機器を確かめ、EEPROM を読む
    pub fn attach(&mut self) -> Result<(), &'static [u8]> {
        self.srev = self.read(r::SREV) & 0xff;
        if self.srev < 0x50 {
            return Err(b"older Atheros chip (not AR5212)");
        }
        self.wakeup(None)?;
        self.phy_rev = self.read(r::PHY_CHIP_ID);
        self.rad_rev = self.radio_revision(r::PHY_SHIFT_5GHZ);
        let rad2 = match self.rad_rev & 0xf0 {
            0x10 => {
                self.radio = Radio::Rf5111;
                self.radio_revision(r::PHY_SHIFT_2GHZ)
            }
            0x30 | 0x40 => {
                self.radio = Radio::Rf5112;
                self.radio_revision(r::PHY_SHIFT_2GHZ)
            }
            _ if self.srev == SREV_AR5213A && self.phy_rev == PHY_5212B => {
                self.radio = Radio::Rf5112;
                self.rad_rev = 0x36; // 5112B
                0
            }
            _ => {
                api::log(&[
                    api::LogPart::Text(b"ath5k: radio "),
                    api::LogPart::Hex(self.rad_rev as u64),
                ]);
                return Err(b"unsupported radio (only RF5111/RF5112)");
            }
        };
        api::log(&[
            api::LogPart::Text(b"ath5k: mac "),
            api::LogPart::Hex(self.srev as u64),
            api::LogPart::Text(b" phy "),
            api::LogPart::Hex(self.phy_rev as u64),
            api::LogPart::Text(b" radio "),
            api::LogPart::Hex(self.rad_rev as u64),
            api::LogPart::Text(b"/"),
            api::LogPart::Hex(rad2 as u64),
        ]);
        if (0xc0..0xe0).contains(&self.srev) {
            return Err(b"PCI-E Atheros chip is not supported");
        }
        if self.srev >= SREV_AR5213A {
            self.set_bits(r::PCICFG, r::PCICFG_RETRY_FIX);
        }
        let mut ee = Eeprom::new();
        ee.read(self)?;
        if ee.pd_gains[MODE_11G] == 0 && ee.pd_gains[MODE_11B] == 0 {
            return Err(b"EEPROM has no 2.4GHz calibration");
        }
        self.mode = if ee.has_11g() { MODE_11G } else { MODE_11B };
        self.ee = ee;
        self.mac = self.eeprom_mac().ok_or(&b"no MAC address in EEPROM"[..])?;
        self.set_lladdr(&self.mac);
        Ok(())
    }

    pub fn read_eeprom(&self, offset: u32) -> Option<u16> {
        self.write(r::EEPROM_BASE, offset);
        self.set_bits(r::EEPROM_CMD, r::EEPROM_CMD_READ);
        for _ in 0..20000 {
            let status = self.read(r::EEPROM_STATUS);
            if status & r::EEPROM_STAT_RDDONE != 0 {
                if status & r::EEPROM_STAT_RDERR != 0 {
                    return None;
                }
                return Some((self.read(r::EEPROM_DATA) & 0xffff) as u16);
            }
            api::delay_us(15);
        }
        None
    }

    pub fn eeprom_mac(&self) -> Option<[u8; 6]> {
        let mut mac = [0u8; 6];
        let mut total = 0u32;
        self.read_eeprom(0x20)?;
        for (i, offset) in (0x1d..=0x1f).rev().enumerate() {
            let data = self.read_eeprom(offset)?;
            total += data as u32;
            mac[2 * i + 1] = data as u8;
            mac[2 * i] = (data >> 8) as u8;
        }
        if total == 0 || total == 3 * 0xffff {
            return None;
        }
        Some(mac)
    }

    pub fn set_lladdr(&self, mac: &[u8; 6]) {
        let pcu = self.read(r::STA_ID1) & 0xffff_0000;
        self.write(r::STA_ID0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.write(r::STA_ID1, pcu | u16::from_le_bytes([mac[4], mac[5]]) as u32);
    }

    pub fn set_bssid(&self, bssid: &[u8; 6], aid: u16) {
        self.write(r::BSSMSKL, 0xffff_ffff);
        self.write(r::BSSMSKU, 0xffff);
        self.write(r::BSS_ID0, u32::from_le_bytes([bssid[0], bssid[1], bssid[2], bssid[3]]));
        self.write(
            r::BSS_ID1,
            u16::from_le_bytes([bssid[4], bssid[5]]) as u32 | (((aid & 0x3fff) as u32) << r::BSS_ID1_AID_S),
        );
    }

    fn write_initvals(&self) {
        let mode = self.mode;
        let mode_regs = |t: &[tables::IniMode]| {
            for (i, &(reg, values)) in t.iter().enumerate() {
                if i % 64 == 63 {
                    api::delay_us(1);
                }
                self.write(reg as u32, values[mode]);
            }
        };
        let regs = |t: &[tables::Ini]| {
            for (i, &(reg, value)) in t.iter().enumerate() {
                if i % 64 == 63 {
                    api::delay_us(1);
                }
                self.write(reg as u32, value);
            }
        };
        mode_regs(&tables::AR5212_MODE_START);
        regs(&tables::AR5212_COMMON_START);
        match self.radio {
            Radio::Rf5111 => {
                mode_regs(&tables::RF5111_MODE_END);
                regs(&tables::RF5111_COMMON_END);
                regs(&tables::RF5111_BBGAIN);
            }
            Radio::Rf5112 => {
                mode_regs(&tables::RF5112_MODE_END);
                regs(&tables::RF5112_COMMON_END);
                regs(&tables::RF5112_BBGAIN);
            }
        }
    }

    // 802.11b なら 22MHz、11g なら 44MHz の時計で数える
    pub fn clock(&self) -> u32 {
        if self.mode == MODE_11B { 22 } else { 44 }
    }

    fn init_core_clock(&self) {
        let clock = self.clock();
        let sclock = if self.radio == Radio::Rf5112 { 39 } else { 31 };
        let usec_reg = self.read(r::USEC_5211);
        let txlat = ms(usec_reg, r::USEC_TX_LATENCY_5211, r::USEC_TX_LATENCY_5211_S);
        let rxlat = ms(usec_reg, r::USEC_RX_LATENCY_5211, r::USEC_RX_LATENCY_5211_S);
        let usec = sm(clock - 1, r::USEC_1, r::USEC_1_S)
            | sm(sclock, r::USEC_32, r::USEC_32_S)
            | sm(txlat, r::USEC_TX_LATENCY_5211, r::USEC_TX_LATENCY_5211_S)
            | sm(rxlat, r::USEC_RX_LATENCY_5211, r::USEC_RX_LATENCY_5211_S);
        self.write(r::USEC_5211, usec);
        self.write_bits(r::DCU_GBL_IFS_MISC, r::DCU_GBL_IFS_MISC_USEC_DUR, r::DCU_GBL_IFS_MISC_USEC_DUR_S, clock);
        if self.radio == Radio::Rf5112 {
            self.write_bits(r::PHY_RF_CTL2, r::PHY_RF_CTL2_TXF2TXD_START, r::PHY_RF_CTL2_TXF2TXD_START_S, 14);
        }
    }

    // 32kHz の時計は使わない
    fn disable_sleep_clock(&self) {
        self.clear_bits(r::PCICFG, r::PCICFG_SLEEP_CLOCK_EN);
        self.write_bits(r::PCICFG, r::PCICFG_SLEEP_CLOCK_RATE, r::PCICFG_SLEEP_CLOCK_RATE_S, 0);
        self.write(r::PHY_SCR, 0x1f);
        self.write(r::PHY_SLMT, r::PHY_SLMT_32MHZ);
        self.write(r::PHY_SCAL, r::PHY_SCAL_32MHZ);
        self.write(r::PHY_SCLOCK, r::PHY_SCLOCK_32MHZ);
        self.write(r::PHY_SDELAY, r::PHY_SDELAY_32MHZ);
        self.write(r::PHY_SPENDING, if self.radio == Radio::Rf5112 { 0x14 } else { 0x18 });
        self.write_bits(r::TSF_PARM, r::TSF_PARM_INC, r::TSF_PARM_INC_S, 1);
        let sclock = if self.radio == Radio::Rf5112 { 39 } else { 31 };
        self.write_bits(r::USEC_5211, r::USEC_32, r::USEC_32_S, sclock);
    }

    fn tweak_initvals(&self) {
        if self.phy_rev >= PHY_5212A {
            self.write(
                r::PHY_ADC_CTL,
                sm(2, r::PHY_ADC_CTL_INBUFGAIN_OFF, r::PHY_ADC_CTL_INBUFGAIN_OFF_S)
                    | sm(2, r::PHY_ADC_CTL_INBUFGAIN_ON, r::PHY_ADC_CTL_INBUFGAIN_ON_S)
                    | r::PHY_ADC_CTL_PWD_DAC_OFF
                    | r::PHY_ADC_CTL_PWD_ADC_OFF,
            );
            self.clear_bits(r::PHY_DAG_CCK_CTL, r::PHY_DAG_CCK_CTL_EN_RSSI_THR);
            self.write_bits(r::PHY_DAG_CCK_CTL, r::PHY_DAG_CCK_CTL_RSSI_THR, r::PHY_DAG_CCK_CTL_RSSI_THR_S, 2);
            self.write(r::SEQ_MASK, 0xf);
        }
        if self.phy_rev >= PHY_5212B {
            self.write(r::PHY_BLUETOOTH, 0);
        }
        if self.phy_rev > PHY_5212B {
            self.clear_bits(r::TXCFG, r::TXCFG_DCU_DBL_BUF_DIS);
        }
        if self.radio == Radio::Rf5112 && self.rad_rev < SREV_RAD_5112A {
            self.write(r::PHY_CCKTXCTL, r::PHY_CCKTXCTL_WORLD);
            self.write(r::PHY_FRAME_CTL, 0xffb8_0d20);
        }
    }

    fn commit_eeprom(&self, freq: u32) {
        let ee = &self.ee;
        let mode = self.mode;
        if self.phy_rev >= PHY_5212A {
            if mode == MODE_11G {
                let mut pwr_delta = (ee.cck_ofdm_power_delta as i32 * 2) / 10;
                let gain_delta = (ee.cck_ofdm_gain_delta as i8) as i32;
                if freq == 2484 {
                    pwr_delta = (ee.scaled_cck_delta as i32 * 2) / 10;
                }
                self.write(
                    r::PHY_TX_PWR_ADJ,
                    sm((-gain_delta) as u32, r::PHY_TX_PWR_ADJ_CCK_GAIN_DELTA, r::PHY_TX_PWR_ADJ_CCK_GAIN_DELTA_S)
                        | sm((-pwr_delta) as u32, r::PHY_TX_PWR_ADJ_CCK_PCDAC_INDEX, r::PHY_TX_PWR_ADJ_CCK_PCDAC_INDEX_S),
                );
            } else {
                self.write(r::PHY_TX_PWR_ADJ, 0);
            }
        }
        self.set_antenna_switch();
        self.write(r::PHY_NFTHRES, (ee.noise_floor_thr[mode] as i32 as u32 & r::PHY_NF_M) | (1 << 9));
        self.write_bits(r::PHY_SETTLING, r::PHY_SETTLING_SWITCH, r::PHY_SETTLING_SWITCH_S, ee.switch_settling[mode] as u32);
        self.write_bits(r::PHY_GAIN, r::PHY_GAIN_TXRX_ATTEN, r::PHY_GAIN_TXRX_ATTEN_S, ee.atn_tx_rx[mode] as u32);
        self.write_bits(r::PHY_DESIRED_SIZE, r::PHY_DESIRED_SIZE_ADC, r::PHY_DESIRED_SIZE_ADC_S, ee.adc_desired_size[mode] as u8 as u32);
        self.write_bits(r::PHY_DESIRED_SIZE, r::PHY_DESIRED_SIZE_PGA, r::PHY_DESIRED_SIZE_PGA_S, ee.pga_desired_size[mode] as u32);
        if ee.version >= 0x4001 {
            self.write_bits(r::PHY_GAIN_2GHZ, r::PHY_GAIN_2GHZ_MARGIN_TXRX, r::PHY_GAIN_2GHZ_MARGIN_TXRX_S, ee.margin_tx_rx[mode] as u32);
        }
        let (end, frm) = (ee.tx_end2xpa_disable[mode] as u32, ee.tx_frm2xpa_enable[mode] as u32);
        self.write(r::PHY_RF_CTL4, (end << 24) | (end << 16) | (frm << 8) | frm);
        self.write_bits(r::PHY_RF_CTL3, r::PHY_RF_CTL3_TXE2XLNA_ON, r::PHY_RF_CTL3_TXE2XLNA_ON_S, ee.tx_end2xlna_enable[mode] as u32);
        self.write_bits(r::PHY_NF, r::PHY_NF_THRESH62, r::PHY_NF_THRESH62_S, ee.thr_62[mode] as u32);
        let refclk = if self.radio == Radio::Rf5112 { 40 } else { 32 };
        let rem = freq % refclk;
        let spur = rem != 0 && (rem < 10 || rem > 22);
        let thr1 = if spur { 2 + ee.false_detect[mode] as u32 } else { 2 };
        self.write_bits(r::PHY_OFDM_SELFCORR, r::PHY_OFDM_SELFCORR_CYPWR_THR1, r::PHY_OFDM_SELFCORR_CYPWR_THR1_S, thr1);
        if ee.version >= 0x4000 {
            self.write_bits(r::PHY_IQ, r::PHY_IQ_CORR_Q_I_COFF, r::PHY_IQ_CORR_Q_I_COFF_S, ee.i_cal[mode] as u32);
            self.write_bits(r::PHY_IQ, r::PHY_IQ_CORR_Q_Q_COFF, r::PHY_IQ_CORR_Q_Q_COFF_S, ee.q_cal[mode] as u32);
            self.set_bits(r::PHY_IQ, r::PHY_IQ_CORR_ENABLE);
        }
        if ee.version >= 0x5001 {
            self.write_bits(r::PHY_HEAVY_CLIP_ENABLE, 0xffff_ffff, 0, 0);
        }
    }

    pub fn set_antenna_switch(&self) {
        let ctl = self.ee.ant_ctl[self.mode];
        self.write_bits(r::PHY_ANT_CTL, r::PHY_ANT_CTL_SWTABLE_IDLE, r::PHY_ANT_CTL_SWTABLE_IDLE_S, ctl[0] | r::PHY_ANT_CTL_TXRX_EN);
        self.write(r::PHY_ANT_SWITCH_TABLE_0, ctl[1]);
        self.write(r::PHY_ANT_SWITCH_TABLE_1, ctl[2]);
    }

    // アンテナは機器に選ばせる（速いダイバーシティ）
    fn set_antenna_default(&self) {
        self.clear_bits(r::STA_ID1, r::STA_ID1_ANTENNA_SETTINGS);
        self.set_antenna_switch();
        if self.mode == MODE_11G {
            self.clear_bits(r::PHY_AGCCTL, r::PHY_AGCCTL_OFDM_DIV_DIS);
        } else {
            self.set_bits(r::PHY_AGCCTL, r::PHY_AGCCTL_OFDM_DIV_DIS);
        }
        self.write_bits(r::PHY_RESTART, r::PHY_RESTART_DIV_GC, r::PHY_RESTART_DIV_GC_S, 4);
        self.set_bits(r::PHY_FAST_ANT_DIV, r::PHY_FAST_ANT_DIV_EN);
        self.write(r::DEFAULT_ANTENNA, 0);
    }

    // 周波数 freq（MHz）で動けるように、機器全体を初期化する
    pub fn reset(&mut self, freq: u32) -> Result<(), &'static [u8]> {
        self.disable_sleep_clock();
        let seq = self.read(r::QUEUE_DCU_SEQNUM_0);
        self.wakeup(Some(freq))?;
        self.write(Hw::phy(0), r::PHY_SHIFT_5GHZ);
        self.write_initvals();
        self.init_core_clock();
        self.tweak_initvals();
        self.commit_eeprom(freq);
        self.write(r::QUEUE_DCU_SEQNUM_0, seq);
        self.pcu_init();
        self.phy_init(freq)?;
        self.set_antenna_default();
        self.init_queue();
        self.write_bits(r::TXCFG, r::TXCFG_SDMAMR, r::TXCFG_SDMAMR_S, 5);
        self.write_bits(r::RXCFG, r::RXCFG_SDMAMW, r::RXCFG_SDMAMW_S, 5);
        self.write(r::PIMR, 0);
        self.write(r::IER, 0);
        self.clear_bits(r::BEACON_5211, r::BEACON_ENABLE);
        self.set_bits(r::BEACON_5211, r::BEACON_RESET_TSF);
        self.clear_keys();
        Ok(())
    }

    fn pcu_init(&self) {
        let mut pcu = self.read(r::STA_ID1) & 0xffff_0000;
        pcu &= !(r::STA_ID1_ADHOC | r::STA_ID1_AP | r::STA_ID1_KEYSRCH_MODE);
        pcu |= r::STA_ID1_KEYSRCH_MODE;
        self.write(r::STA_ID1, pcu);
        self.set_lladdr(&self.mac);
        self.set_bssid(&self.bssid, self.aid);
        self.write_rate_duration();
        self.write(r::RSSI_THR, 129 | (7 << r::RSSI_THR_BMISS_5211_S));
        self.write(
            r::QOS_NOACK,
            sm(2, r::QOS_NOACK_2BIT_VALUES, r::QOS_NOACK_2BIT_VALUES_S) | sm(5, r::QOS_NOACK_BIT_OFFSET, r::QOS_NOACK_BIT_OFFSET_S),
        );
        self.set_bits(r::STA_ID1, r::STA_ID1_BASE_RATE_11B | r::STA_ID1_ACKCTS_6MB);
    }

    // 返事（ACK）にかかる時間を、送るレートごとに書いておく
    fn write_rate_duration(&self) {
        for (i, &(hw, _, _)) in RATES.iter().enumerate() {
            let ack = if i < 4 { RATES[0] } else { RATES[4] };
            let dur = frame_duration(10, ack.1, ack.2, false);
            self.write(r::RATE_DUR_BASE + ((hw as u32) << 2), dur);
            if i >= 1 && i < 4 {
                let dur = frame_duration(10, ack.1, ack.2, true);
                self.write(r::RATE_DUR_BASE + (((hw | 0x04) as u32) << 2), dur);
            }
        }
    }

    fn init_queue(&self) {
        // 送る列は 0 番だけ使う
        self.write(
            r::QUEUE_DFS_LOCAL_IFS_0,
            sm(15, r::DCU_LCL_IFS_CW_MIN, r::DCU_LCL_IFS_CW_MIN_S)
                | sm(1023, r::DCU_LCL_IFS_CW_MAX, r::DCU_LCL_IFS_CW_MAX_S)
                | sm(2, r::DCU_LCL_IFS_AIFS, r::DCU_LCL_IFS_AIFS_S),
        );
        self.write(
            r::QUEUE_DFS_RETRY_LIMIT_0,
            sm(4, r::DCU_RETRY_LMT_RTS, r::DCU_RETRY_LMT_RTS_S)
                | sm(4, r::DCU_RETRY_LMT_STA_RTS, r::DCU_RETRY_LMT_STA_RTS_S)
                | sm(7, r::DCU_RETRY_LMT_STA_DATA, r::DCU_RETRY_LMT_STA_DATA_S),
        );
        self.set_bits(r::QUEUE_DFS_MISC_0, r::DCU_MISC_FRAG_WAIT);
        self.write(r::QUEUE_QCUMASK_0, 1);
        // 時間の間隔（スロット 20us = 古い 11b の機器がいても大丈夫な長さ）
        let clock = self.clock();
        let slot = 20;
        let sifs = 10;
        let ack = frame_duration(10, RATES[0].1, RATES[0].2, false);
        self.write(r::DCU_GBL_IFS_SLOT, slot * clock);
        self.write(r::DCU_GBL_IFS_EIFS, (ack + sifs + 2 * slot) * clock);
        self.write_bits(r::DCU_GBL_IFS_MISC, r::DCU_GBL_IFS_MISC_SIFS_DUR_USEC, r::DCU_GBL_IFS_MISC_SIFS_DUR_USEC_S, sifs);
        self.write(r::DCU_GBL_IFS_SIFS, (sifs - 2) * clock);
    }

    // 鍵の表を空にする（暗号はソフトウェアで行う）
    fn clear_keys(&self) {
        for entry in 0..128u32 {
            let base = r::KEYTABLE_0 + entry * 32;
            for word in 0..8 {
                self.write(base + word * 4, 0);
            }
            self.write(base + 5 * 4, r::KEYTABLE_TYPE_NULL);
        }
    }

    pub fn set_rx_filter(&self, filter: u32) {
        self.clear_bits(r::RXCFG, r::RXCFG_ZLFDMA);
        self.write(r::RX_FILTER, filter & 0xff);
        self.write(r::PHY_ERR_FIL, 0);
        self.write(r::MCAST_FILTER0, 0xffff_ffff);
        self.write(r::MCAST_FILTER1, 0xffff_ffff);
    }

    pub fn start_rx(&self, desc: u32) {
        self.write(r::RXDP, desc);
        self.write(r::CR, r::CR_RXE);
        self.read(r::CR);
        self.clear_bits(r::DIAG_SW_5211, r::DIAG_SW_DIS_RX_5211);
    }

    pub fn stop_rx(&self) {
        self.set_bits(r::DIAG_SW_5211, r::DIAG_SW_DIS_RX_5211);
        self.write(r::CR, r::CR_RXD);
        for _ in 0..1000 {
            if self.read(r::CR) & r::CR_RXE == 0 {
                break;
            }
            api::delay_us(100);
        }
    }

    pub fn tx_active(&self) -> bool {
        self.read(r::QCU_TXE) & 1 != 0
    }

    pub fn start_tx(&self, desc: u32) {
        self.write(r::QUEUE_TXDP_0, desc);
        self.write(r::QCU_TXE, 1);
    }

    pub fn stop_tx(&self) {
        self.write(r::QCU_TXD, 1);
        for _ in 0..1000 {
            if self.read(r::QCU_TXE) & 1 == 0 {
                break;
            }
            api::delay_us(100);
        }
        self.write(r::QCU_TXD, 0);
    }
}

// 2.4GHz のレート: (機器の番号, 100kbps 単位, OFDM か)
pub const RATES: [(u8, u32, bool); 12] = [
    (0x1b, 10, false),
    (0x1a, 20, false),
    (0x19, 55, false),
    (0x18, 110, false),
    (0x0b, 60, true),
    (0x0f, 90, true),
    (0x0a, 120, true),
    (0x0e, 180, true),
    (0x09, 240, true),
    (0x0d, 360, true),
    (0x08, 480, true),
    (0x0c, 540, true),
];

// len byte（FCS を除く）のフレームを送るのにかかる時間（us、SIFS を含む）
pub fn frame_duration(len: u32, rate: u32, ofdm: bool, short_preamble: bool) -> u32 {
    if ofdm {
        16 + 16 + 4 + 4 * ((16 + 8 * (len + 4) + 6) * 10).div_ceil(4 * rate)
    } else {
        let preamble = if short_preamble { 72 + 24 } else { 144 + 48 };
        10 + preamble + (8 * (len + 4) * 10).div_ceil(rate)
    }
}
