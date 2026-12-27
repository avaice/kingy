// AR5212 の EEPROM（機器ごとの較正値）を読む。Linux の ath5k（ISC ライセンス）の手順をもとにしている
//   Copyright (c) 2004-2008 Reyk Floeter <reyk@openbsd.org>
//   Copyright (c) 2006-2009 Nick Kossifidis <mickflemm@gmail.com>
//   Copyright (c) 2008-2009 Felix Fietkau <nbd@openwrt.org>
//   Permission to use, copy, modify, and distribute this software for any
//   purpose with or without fee is hereby granted, provided that the above
//   copyright notice and this permission notice appear in all copies.
use super::hw::{Hw, MODE_11B, MODE_11G};

const INFO_BASE: u32 = 0xc0;
const INFO_MAX: u32 = 0x400 - INFO_BASE;
const CHANNEL_DIS: u16 = 0xff;

// 較正の曲線（出力の強さと、機器に渡す値の対応）
#[derive(Clone, Copy)]
pub struct Curve {
    pub points: usize,
    pub step: [u8; 11],
    pub pwr: [i16; 11], // 0.25dB 単位
}

#[derive(Clone, Copy)]
pub struct Pier {
    pub freq: u16,
    pub min_pwr: i16,
    pub max_pwr: i16,
    pub curves: [Curve; 2], // pd_gains の順
}

#[derive(Clone, Copy)]
pub struct RatePower {
    pub freq: u16,
    pub t6to24: u16,
    pub t36: u16,
    pub t48: u16,
    pub t54: u16,
}

pub struct Eeprom {
    pub version: u16,
    pub header: u16,
    pub misc0: u16,
    pub misc1: u16,
    // 以下は mode（0=11a, 1=11b, 2=11g）ごと
    pub ant_ctl: [[u32; 3]; 3],
    pub switch_settling: [u8; 3],
    pub atn_tx_rx: [u8; 3],
    pub adc_desired_size: [i8; 3],
    pub ob: [[u8; 2]; 3],
    pub db: [[u8; 2]; 3],
    pub tx_end2xlna_enable: [u8; 3],
    pub thr_62: [u8; 3],
    pub tx_end2xpa_disable: [u8; 3],
    pub tx_frm2xpa_enable: [u8; 3],
    pub pga_desired_size: [u8; 3],
    pub noise_floor_thr: [i16; 3],
    pub x_gain: [u8; 3],
    pub xpd: [u8; 3],
    pub false_detect: [u8; 3],
    pub i_gain: [u8; 3],
    pub margin_tx_rx: [u8; 3],
    pub i_cal: [u8; 3],
    pub q_cal: [u8; 3],
    pub cck_ofdm_power_delta: u16,
    pub cck_ofdm_gain_delta: u16,
    pub scaled_cck_delta: u16,
    pub n_piers: [usize; 3],
    pub piers: [[Pier; 3]; 3],
    pub pd_gains: [usize; 3],
    pub pdc_to_idx: [[u8; 2]; 3],
    pub linear: bool, // RF5112 形式（曲線が直線で書かれている）
    pub rate_pwr_num: [usize; 3],
    pub rate_pwr: [[RatePower; 3]; 3],
}

const CURVE0: Curve = Curve { points: 0, step: [0; 11], pwr: [0; 11] };
const PIER0: Pier = Pier { freq: 0, min_pwr: 0, max_pwr: 0, curves: [CURVE0; 2] };
const RATE0: RatePower = RatePower { freq: 0, t6to24: 0, t36: 0, t48: 0, t54: 0 };

impl Eeprom {
    pub const fn new() -> Eeprom {
        Eeprom {
            version: 0,
            header: 0,
            misc0: 0,
            misc1: 0,
            ant_ctl: [[0; 3]; 3],
            switch_settling: [0; 3],
            atn_tx_rx: [0; 3],
            adc_desired_size: [0; 3],
            ob: [[0; 2]; 3],
            db: [[0; 2]; 3],
            tx_end2xlna_enable: [0; 3],
            thr_62: [0; 3],
            tx_end2xpa_disable: [0; 3],
            tx_frm2xpa_enable: [0; 3],
            pga_desired_size: [0; 3],
            noise_floor_thr: [0; 3],
            x_gain: [0; 3],
            xpd: [0; 3],
            false_detect: [0; 3],
            i_gain: [0; 3],
            margin_tx_rx: [0; 3],
            i_cal: [0; 3],
            q_cal: [0; 3],
            cck_ofdm_power_delta: 0,
            cck_ofdm_gain_delta: 0,
            scaled_cck_delta: 0,
            n_piers: [0; 3],
            piers: [[PIER0; 3]; 3],
            pd_gains: [0; 3],
            pdc_to_idx: [[0; 2]; 3],
            linear: false,
            rate_pwr_num: [0; 3],
            rate_pwr: [[RATE0; 3]; 3],
        }
    }

    pub fn has_11g(&self) -> bool {
        (self.header >> MODE_11G) & 1 != 0
    }

    fn has_11b(&self) -> bool {
        (self.header >> MODE_11B) & 1 != 0
    }

    fn has_11a(&self) -> bool {
        self.header & 1 != 0
    }

    // 版によって場所が違う
    fn off(&self, old: u32, new: u32) -> u32 {
        if self.version >= 0x3003 { new } else { old }
    }

    fn bin2freq(&self, bin: u16) -> u16 {
        if bin == CHANNEL_DIS {
            bin
        } else if self.version > 0x3002 {
            bin + 2300
        } else {
            bin + 2400
        }
    }

    pub fn read(&mut self, hw: &Hw) -> Result<(), &'static [u8]> {
        let rd = |offset: u32| hw.read_eeprom(offset).ok_or(&b"EEPROM read failed"[..]);
        self.version = rd(INFO_BASE + 1)?;
        self.header = rd(INFO_BASE + 2)?;
        super::super::api::log(&[
            super::super::api::LogPart::Text(b"ath5k: EEPROM version "),
            super::super::api::LogPart::Hex(self.version as u64),
            super::super::api::LogPart::Text(b" header "),
            super::super::api::LogPart::Hex(self.header as u64),
        ]);
        if self.version < 0x3002 {
            return Err(b"EEPROM version too old");
        }
        // 中身が正しいか確かめる
        let mut max = INFO_MAX;
        let upper = rd(0x1c)? as u32;
        if upper != 0 {
            let lower = rd(0x1b)? as u32;
            let end = (((upper & 0xfff0) >> 4) << 16) | lower;
            max = end.saturating_sub(INFO_BASE);
            if max > 3 * INFO_MAX {
                return Err(b"EEPROM size is wrong");
            }
        }
        let mut sum = 0u16;
        for i in 0..max {
            sum ^= rd(INFO_BASE + i)?;
        }
        if sum != 0xffff {
            return Err(b"EEPROM checksum is wrong");
        }
        if self.version >= 0x4000 {
            self.misc0 = rd(INFO_BASE + 4)?;
            self.misc1 = rd(INFO_BASE + 5)?;
        }
        if self.version < 0x3003 {
            let v = rd(0xec)?;
            self.ob[MODE_11B][0] = (v & 7) as u8;
            self.db[MODE_11B][0] = ((v >> 3) & 7) as u8;
            let v = rd(0xed)?;
            self.ob[MODE_11G][0] = (v & 7) as u8;
            self.db[MODE_11G][0] = ((v >> 3) & 7) as u8;
        }
        for mode in [MODE_11B, MODE_11G] {
            let mut o = if mode == MODE_11B { self.off(0xd0, 0xf2) } else { self.off(0xda, 0x10d) };
            self.read_ants(&rd, &mut o, mode)?;
            self.read_modes(&rd, &mut o, mode)?;
        }
        if self.version <= 0x3002 {
            self.thr_62[MODE_11B] = 28;
            self.thr_62[MODE_11G] = 28;
        }
        let eemap = (self.misc0 >> 14) & 3;
        if self.version >= 0x4000 && eemap == 1 {
            self.linear = true;
        } else if self.version >= 0x5000 && eemap == 2 {
            return Err(b"RF2413 style EEPROM is not supported");
        }
        for mode in [MODE_11B, MODE_11G] {
            if self.linear {
                self.read_pcal_5112(&rd, mode)?;
            } else {
                self.read_pcal_5111(&rd, mode)?;
            }
            self.read_target_power(&rd, mode)?;
        }
        Ok(())
    }

    fn read_ants(&mut self, rd: &dyn Fn(u32) -> Result<u16, &'static [u8]>, o: &mut u32, mode: usize) -> Result<(), &'static [u8]> {
        let mut next = || {
            let v = rd(*o);
            *o += 1;
            v.map(|v| v as u32)
        };
        let mut ac = [0u32; 11];
        let v = next()?;
        self.switch_settling[mode] = ((v >> 8) & 0x7f) as u8;
        self.atn_tx_rx[mode] = ((v >> 2) & 0x3f) as u8;
        ac[0] = (v << 4) & 0x3f;
        let v = next()?;
        ac[0] |= (v >> 12) & 0xf;
        ac[1] = (v >> 6) & 0x3f;
        ac[2] = v & 0x3f;
        let v = next()?;
        ac[3] = (v >> 10) & 0x3f;
        ac[4] = (v >> 4) & 0x3f;
        ac[5] = (v << 2) & 0x3f;
        let v = next()?;
        ac[5] |= (v >> 14) & 3;
        ac[6] = (v >> 8) & 0x3f;
        ac[7] = (v >> 2) & 0x3f;
        ac[8] = (v << 4) & 0x3f;
        let v = next()?;
        ac[8] |= (v >> 12) & 0xf;
        ac[9] = (v >> 6) & 0x3f;
        ac[10] = v & 0x3f;
        self.ant_ctl[mode] = [
            ac[0] << 4,
            ac[1] | (ac[2] << 6) | (ac[3] << 12) | (ac[4] << 18) | (ac[5] << 24),
            ac[6] | (ac[7] << 6) | (ac[8] << 12) | (ac[9] << 18) | (ac[10] << 24),
        ];
        Ok(())
    }

    fn read_modes(&mut self, rd: &dyn Fn(u32) -> Result<u16, &'static [u8]>, o: &mut u32, mode: usize) -> Result<(), &'static [u8]> {
        let mut next = || {
            let v = rd(*o);
            *o += 1;
            v
        };
        self.n_piers[mode] = 0;
        let v = next()?;
        self.adc_desired_size[mode] = (v >> 8) as u8 as i8;
        self.ob[mode][1] = ((v >> 4) & 7) as u8;
        self.db[mode][1] = (v & 7) as u8;
        let v = next()?;
        self.tx_end2xlna_enable[mode] = (v >> 8) as u8;
        self.thr_62[mode] = v as u8;
        if self.version <= 0x3002 {
            self.thr_62[mode] = 28;
        }
        let v = next()?;
        self.tx_end2xpa_disable[mode] = (v >> 8) as u8;
        self.tx_frm2xpa_enable[mode] = v as u8;
        let v = next()?;
        self.pga_desired_size[mode] = (v >> 8) as u8;
        self.noise_floor_thr[mode] = v as u8 as i8 as i16;
        if self.version <= 0x3002 {
            self.noise_floor_thr[mode] = -1;
        }
        let mut v = next()?;
        self.x_gain[mode] = ((v >> 1) & 0xf) as u8;
        self.xpd[mode] = (v & 1) as u8;
        if self.version >= 0x3003 {
            v = next()?;
            self.false_detect[mode] = ((v >> 6) & 0x7f) as u8;
            self.ob[mode][0] = (v & 7) as u8;
            self.db[mode][0] = ((v >> 3) & 7) as u8;
        }
        if self.version < 0x3004 {
            self.i_gain[mode] = 10;
            self.cck_ofdm_power_delta = 15;
        } else {
            self.i_gain[mode] = ((v >> 13) & 7) as u8;
            let v = next()?;
            self.i_gain[mode] |= ((v << 3) & 0x38) as u8;
            if mode == MODE_11G {
                self.cck_ofdm_power_delta = (v >> 3) & 0xff;
                if self.version >= 0x4006 {
                    self.scaled_cck_delta = (v >> 11) & 0x1f;
                }
            }
        }
        if self.version < 0x4000 {
            return Ok(());
        }
        let mut freqs = [CHANNEL_DIS; 3];
        if mode == MODE_11B {
            let v = next()?;
            freqs[0] = v & 0xff;
            freqs[1] = (v >> 8) & 0xff;
            let v = next()?;
            freqs[2] = v & 0xff;
            if self.version >= 0x4001 {
                self.margin_tx_rx[mode] = ((v >> 8) & 0x3f) as u8;
            }
        } else {
            let v = next()?;
            freqs[0] = v & 0xff;
            freqs[1] = (v >> 8) & 0xff;
            next()?; // ターボの出力（使わない）
            let v = next()?;
            freqs[2] = v & 0xff;
            if self.version >= 0x4001 {
                self.margin_tx_rx[mode] = ((v >> 8) & 0x3f) as u8;
            }
            let v = next()?;
            self.i_cal[mode] = ((v >> 5) & 0x3f) as u8;
            self.q_cal[mode] = (v & 0x1f) as u8;
            if self.version >= 0x4002 {
                self.cck_ofdm_gain_delta = next()? & 0xff;
            }
        }
        for (i, &bin) in freqs.iter().enumerate() {
            let freq = self.bin2freq(bin);
            self.piers[mode][i].freq = freq;
            if freq != CHANNEL_DIS {
                self.n_piers[mode] += 1;
            }
        }
        Ok(())
    }

    fn read_pcal_5111(&mut self, rd: &dyn Fn(u32) -> Result<u16, &'static [u8]>, mode: usize) -> Result<(), &'static [u8]> {
        let mut o = self.off(0x100, 0x150);
        let freqs = if mode == MODE_11B {
            if !self.has_11b() && !self.has_11g() {
                return Ok(());
            }
            o += 0x37;
            [2412, 2447, 2484]
        } else {
            if !self.has_11g() {
                return Ok(());
            }
            o += 0x46;
            [2312, 2412, 2484]
        };
        // 曲線の番号（x_gain は逆向き）
        let idx = (0..4).find(|i| (self.x_gain[mode] >> i) & 1 == 0).ok_or(&b"EEPROM has no power curve"[..])?;
        self.pdc_to_idx[mode] = [idx as u8, idx as u8];
        self.pd_gains[mode] = 1;
        self.n_piers[mode] = 3;
        const IP3: [u32; 11] = [0, 5, 10, 20, 30, 50, 70, 85, 90, 95, 100];
        const IP32: [u32; 11] = [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        let ip = if self.version >= 0x3002 { &IP32 } else { &IP3 };
        for (i, &freq) in freqs.iter().enumerate() {
            let mut w = [0u32; 5];
            for word in w.iter_mut() {
                *word = rd(o)? as u32;
                o += 1;
            }
            let max = (w[0] >> 10) & 0x3f;
            let min = (w[0] >> 4) & 0x3f;
            let mut p = [0u32; 11];
            p[0] = ((w[0] << 2) & 0x3f) | ((w[1] >> 14) & 3);
            p[1] = (w[1] >> 8) & 0x3f;
            p[2] = (w[1] >> 2) & 0x3f;
            p[3] = ((w[1] << 4) & 0x3f) | ((w[2] >> 12) & 0xf);
            p[4] = (w[2] >> 6) & 0x3f;
            p[5] = w[2] & 0x3f;
            p[6] = (w[3] >> 10) & 0x3f;
            p[7] = (w[3] >> 4) & 0x3f;
            p[8] = ((w[3] << 2) & 0x3f) | ((w[4] >> 14) & 3);
            p[9] = (w[4] >> 8) & 0x3f;
            p[10] = (w[4] >> 2) & 0x3f;
            let pier = &mut self.piers[mode][i];
            pier.freq = freq;
            let curve = &mut pier.curves[0];
            curve.points = 11;
            for k in 0..11 {
                curve.pwr[k] = 2 * p[k] as i16;
                curve.step[k] = ((ip[k] * max + (100 - ip[k]) * min) / 100) as u8;
            }
            pier.min_pwr = curve.pwr[0];
            pier.max_pwr = curve.pwr[10];
        }
        Ok(())
    }

    fn read_pcal_5112(&mut self, rd: &dyn Fn(u32) -> Result<u16, &'static [u8]>, mode: usize) -> Result<(), &'static [u8]> {
        let mut gains = 0;
        for i in 0..4u8 {
            if (self.x_gain[mode] >> i) & 1 != 0 {
                if gains == 2 {
                    return Err(b"EEPROM has too many power curves");
                }
                self.pdc_to_idx[mode][gains] = i;
                gains += 1;
            }
        }
        if gains == 0 {
            return Err(b"EEPROM has no power curve");
        }
        self.pd_gains[mode] = gains;
        let mut o = self.off(0x100, 0x150);
        if mode == MODE_11B {
            if self.has_11a() {
                o += 0x37;
            }
        } else if self.has_11a() {
            o += 0x46;
        } else if self.has_11b() {
            o += 0x5;
        }
        for i in 0..self.n_piers[mode] {
            let mut w = [0u16; 5];
            for word in w.iter_mut() {
                *word = rd(o)?;
                o += 1;
            }
            let pwr_x0 = [w[0] as u8 as i8, (w[0] >> 8) as u8 as i8, w[1] as u8 as i8, (w[1] >> 8) as u8 as i8];
            let mut pcdac_x0 = [0u8, (w[2] & 0x1f) as u8, ((w[2] >> 5) & 0x1f) as u8, ((w[2] >> 10) & 0x1f) as u8];
            let pwr_x3 = [w[3] as u8 as i8 as i16, (w[3] >> 8) as u8 as i8 as i16, (w[4] & 0xff) as i16];
            let pier = &mut self.piers[mode][i];
            if self.version >= 0x4003 {
                pcdac_x0[0] = ((w[4] >> 8) & 0x3f) as u8;
                pier.max_pwr = pwr_x0[3] as i16;
            } else {
                pcdac_x0[0] = 1;
                pier.max_pwr = (w[4] >> 8) as u8 as i8 as i16;
            }
            let c0 = &mut pier.curves[0];
            c0.points = 4;
            c0.step[0] = pcdac_x0[0];
            c0.pwr[0] = pwr_x0[0] as i16;
            for k in 1..4 {
                c0.pwr[k] = pwr_x0[k] as i16;
                c0.step[k] = c0.step[k - 1].wrapping_add(pcdac_x0[k]);
            }
            pier.min_pwr = pier.curves[0].pwr[0];
            if gains == 2 {
                let c1 = &mut pier.curves[1];
                c1.points = 3;
                c1.step[..3].copy_from_slice(&[20, 35, 63]);
                c1.pwr[..3].copy_from_slice(&pwr_x3);
                pier.min_pwr = pwr_x3[0];
            }
        }
        Ok(())
    }

    fn read_target_power(&mut self, rd: &dyn Fn(u32) -> Result<u16, &'static [u8]>, mode: usize) -> Result<(), &'static [u8]> {
        let groups = self.off(0x100, 0x150);
        let mut o = (self.misc1 & 0xfff) as u32
            + if mode == MODE_11B { self.off(groups + 0x65, 0x10) } else { self.off(groups + 0x69, 0x14) };
        let count = if mode == MODE_11B { 2 } else { 3 };
        self.rate_pwr_num[mode] = count;
        for i in 0..count {
            let v = rd(o)?;
            let v2 = rd(o + 1)?;
            o += 2;
            let mut t = RATE0;
            if self.version <= 0x3002 {
                t.freq = self.bin2freq((v >> 9) & 0x7f);
                t.t6to24 = (v >> 3) & 0x3f;
                t.t36 = (v << 3) & 0x3f;
                t.t36 |= (v2 >> 13) & 7;
                t.t48 = (v2 >> 7) & 0x3f;
                t.t54 = (v2 >> 1) & 0x3f;
            } else {
                t.freq = self.bin2freq((v >> 8) & 0xff);
                t.t6to24 = (v >> 2) & 0x3f;
                t.t36 = (v << 4) & 0x3f;
                t.t36 |= (v2 >> 12) & 0xf;
                t.t48 = (v2 >> 6) & 0x3f;
                t.t54 = v2 & 0x3f;
            }
            if t.freq == CHANNEL_DIS || v2 == 0 {
                self.rate_pwr_num[mode] = i;
                break;
            }
            self.rate_pwr[mode][i] = t;
        }
        Ok(())
    }
}
