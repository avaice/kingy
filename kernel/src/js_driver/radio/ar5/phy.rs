// AR5212 の無線部（周波数、利得、較正、アンテナ）。Linux の ath5k（ISC ライセンス）の手順をもとにしている
//   Copyright (c) 2004-2007 Reyk Floeter <reyk@openbsd.org>
//   Copyright (c) 2006-2009 Nick Kossifidis <mickflemm@gmail.com>
//   Copyright (c) 2007-2008 Jiri Slaby <jirislaby@gmail.com>
//   Copyright (c) 2008-2009 Felix Fietkau <nbd@openwrt.org>
//   Permission to use, copy, modify, and distribute this software for any
//   purpose with or without fee is hereby granted, provided that the above
//   copyright notice and this permission notice appear in all copies.
use super::hw::{bitswap, ms, Hw, Radio, MODE_11B, PHY_5212A, SREV_RAD_5112A};
use super::regs as r;
use super::tables::{self, RfReg};
use crate::js_driver::radio::api;

// RF レジスタの番号（ath5k の enum ath5k_rf_regs_idx と同じ順）
const OB_2GHZ: u8 = 1;
const DB_2GHZ: u8 = 3;
const PWD_XPD: u8 = 7;
const XPD_SEL: u8 = 8;
const XPD_GAIN: u8 = 9;
const PD_GAIN_LO: u8 = 10;
const PD_GAIN_HI: u8 = 11;
const HIGH_VC_CP: u8 = 12;
const MID_VC_CP: u8 = 13;
const LOW_VC_CP: u8 = 14;
const PUSH_UP: u8 = 15;
const PAD2GND: u8 = 16;
const XB2_LVL: u8 = 17;
const XB5_LVL: u8 = 18;
const PWD_84: u8 = 20;
const PWD_90: u8 = 21;
const PWD_130: u8 = 22;
const PWD_131: u8 = 23;
const PWD_132: u8 = 24;
const PWD_136: u8 = 25;
const PWD_137: u8 = 26;
const PWD_138: u8 = 27;
const PWD_166: u8 = 28;
const PWD_167: u8 = 29;
const GAIN_I: u8 = 31;
const PLO_SEL: u8 = 32;
const RFGAIN_SEL: u8 = 33;
const MIXGAIN_OVR: u8 = 39;

// 利得の初期値（ath5k の rfgain_opt の既定の段）
const GAIN_STEP_5111: [u32; 4] = [4, 1, 1, 0];
const GAIN_STEP_5112: [u32; 7] = [2, 0, 0, 0, 0, 0, 0];

impl Hw {
    fn rf_tables(&self) -> (&'static [RfReg], &'static [tables::Rfb]) {
        match self.radio {
            Radio::Rf5111 => (&tables::RF_REGS_5111, &tables::RFB_5111),
            Radio::Rf5112 if self.rad_rev >= SREV_RAD_5112A => (&tables::RF_REGS_5112A, &tables::RFB_5112A),
            Radio::Rf5112 => (&tables::RF_REGS_5112, &tables::RFB_5112),
        }
    }

    // RF の値の列（rfb）の一部を書き換える
    fn rfb_op(&mut self, regs: &[RfReg], value: u32, id: u8) {
        let Some(reg) = regs.iter().find(|reg| reg.index == id) else {
            return;
        };
        let (bits, first, col) = (reg.len as u32, reg.pos as u32, reg.col as u32);
        if col > 3 || bits > 32 || first + bits > 319 || first == 0 {
            return;
        }
        let mut entry = ((first - 1) / 8) as usize + self.rf_offset[reg.bank as usize];
        let mut pos = (first - 1) % 8;
        let mut data = bitswap(value, bits);
        let mut left = bits as i32;
        while left > 0 && entry < self.rfb_len {
            let last = if pos + left as u32 > 8 { 8 } else { pos + left as u32 };
            let mask = (((1u32 << last) - 1) ^ ((1u32 << pos) - 1)) << (col * 8);
            self.rfb[entry] = (self.rfb[entry] & !mask) | (((data << pos) << (col * 8)) & mask);
            data >>= 8 - pos;
            left -= (8 - pos) as i32;
            pos = 0;
            entry += 1;
        }
    }

    fn rfregs_init(&mut self) {
        let mode = self.mode;
        let (regs, init) = self.rf_tables();
        let mut bank = usize::MAX;
        self.rfb_len = init.len().min(self.rfb.len());
        for (i, &(b, _, values)) in init.iter().take(self.rfb_len).enumerate() {
            if bank != b as usize {
                bank = b as usize;
                self.rf_offset[bank] = i;
            }
            self.rfb[i] = values[mode];
        }
        let (ob, db) = (self.ee.ob[mode][0] as u32, self.ee.db[mode][0] as u32);
        self.rfb_op(regs, ob, OB_2GHZ);
        self.rfb_op(regs, db, DB_2GHZ);
        let ee_xpd = self.ee.xpd[mode] as u32;
        let ee_x_gain = self.ee.x_gain[mode] as u32;
        let ee_i_gain = self.ee.i_gain[mode] as u32;
        match self.radio {
            Radio::Rf5111 => {
                if mode != MODE_11B {
                    let g = GAIN_STEP_5111;
                    self.write_bits(r::PHY_FRAME_CTL, r::PHY_FRAME_CTL_TX_CLIP, r::PHY_FRAME_CTL_TX_CLIP_S, g[0]);
                    self.rfb_op(regs, g[1], PWD_90);
                    self.rfb_op(regs, g[2], PWD_84);
                    self.rfb_op(regs, g[3], RFGAIN_SEL);
                }
                self.rfb_op(regs, (ee_xpd == 0) as u32, PWD_XPD);
                self.rfb_op(regs, ee_x_gain, XPD_GAIN);
                self.rfb_op(regs, ee_i_gain, GAIN_I);
                self.rfb_op(regs, ee_xpd, PLO_SEL);
            }
            Radio::Rf5112 => {
                if mode != MODE_11B {
                    let g = GAIN_STEP_5112;
                    for (value, id) in g.iter().zip([MIXGAIN_OVR, PWD_138, PWD_137, PWD_136, PWD_132, PWD_131, PWD_130]) {
                        self.rfb_op(regs, *value, id);
                    }
                }
                self.rfb_op(regs, ee_xpd, XPD_SEL);
                if self.rad_rev < SREV_RAD_5112A {
                    self.rfb_op(regs, ee_x_gain, XPD_GAIN);
                } else {
                    let idx = self.ee.pdc_to_idx[mode];
                    let hi = if self.ee.pd_gains[mode] > 1 { idx[1] } else { idx[0] };
                    self.rfb_op(regs, idx[0] as u32, PD_GAIN_LO);
                    self.rfb_op(regs, hi as u32, PD_GAIN_HI);
                    if self.rad_rev & 0xf > 0 {
                        for id in [HIGH_VC_CP, MID_VC_CP, LOW_VC_CP, PUSH_UP] {
                            self.rfb_op(regs, 2, id);
                        }
                    }
                    if self.phy_rev >= PHY_5212A {
                        for id in [PAD2GND, XB2_LVL, XB5_LVL, PWD_167, PWD_166] {
                            self.rfb_op(regs, 1, id);
                        }
                    }
                }
                self.rfb_op(regs, ee_i_gain, GAIN_I);
            }
        }
        for (i, &(_, reg, _)) in init.iter().take(self.rfb_len).enumerate() {
            if i % 64 == 63 {
                api::delay_us(1);
            }
            self.write(reg as u32, self.rfb[i]);
        }
    }

    fn rfgain_init(&self) {
        let table: &[(u16, u32)] = match self.radio {
            Radio::Rf5111 => &tables::RFGAIN_5111_2GHZ,
            Radio::Rf5112 => &tables::RFGAIN_5112_2GHZ,
        };
        for (i, &(reg, value)) in table.iter().enumerate() {
            if i % 64 == 63 {
                api::delay_us(1);
            }
            self.write(reg as u32, value);
        }
    }

    fn set_channel(&self, freq: u32) -> Result<(), &'static [u8]> {
        match self.radio {
            Radio::Rf5111 => {
                let ch = (freq - 2407) / 5;
                let (athchan, flags) = if freq == 2484 { (124, 0x44) } else { (115 + ch, 0x46) };
                let data0 = ((bitswap(flags, 8) & 0xff) << 5) | (1 << 4);
                let data1 = ((bitswap(athchan - 24, 8) & 0xff) << 2) | (1 << 1) | (1 << 10) | 1;
                self.write(r::RF_BUFFER, (data1 & 0xff) | ((data0 & 0xff) << 8));
                self.write(r::RF_BUFFER_CONTROL_3, ((data1 >> 8) & 0xff) | (data0 & 0xff00));
            }
            Radio::Rf5112 => {
                let (data0, data1) = if (freq - 2224) % 5 == 0 {
                    (((2 * (freq - 704)) - 3040) / 10, 1)
                } else if (freq - 2192) % 5 == 0 {
                    (((2 * (freq - 672)) - 3040) / 10, 0)
                } else {
                    return Err(b"bad channel");
                };
                let data0 = bitswap((data0 << 2) & 0xff, 8);
                let data = (data0 << 4) | (data1 << 1) | 0x1001;
                self.write(r::RF_BUFFER, data & 0xff);
                self.write(r::RF_BUFFER_CONTROL_5, (data >> 8) & 0x7f);
            }
        }
        self.set_bits(r::PHY_CCKTXCTL, if freq == 2484 { r::PHY_CCKTXCTL_JAPAN } else { r::PHY_CCKTXCTL_WORLD });
        Ok(())
    }

    fn write_ofdm_timings(&self, freq: u32) {
        let scaled = ((5 * (40u32 << 24)) / 2) / freq;
        if scaled == 0 {
            return;
        }
        let exp = 31 - scaled.leading_zeros();
        let exp = 14 - (exp - 24);
        let man = scaled + (1 << (24 - exp - 1));
        let ds_man = man >> (24 - exp);
        let ds_exp = exp - 16;
        self.write_bits(r::PHY_TIMING_3, r::PHY_TIMING_3_DSC_MAN, r::PHY_TIMING_3_DSC_MAN_S, ds_man);
        self.write_bits(r::PHY_TIMING_3, r::PHY_TIMING_3_DSC_EXP, r::PHY_TIMING_3_DSC_EXP_S, ds_exp);
    }

    pub fn phy_init(&mut self, freq: u32) -> Result<(), &'static [u8]> {
        self.txpower(freq);
        if self.mode != MODE_11B {
            self.write_ofdm_timings(freq);
        }
        self.rfgain_init();
        api::delay_us(1000);
        self.rfregs_init();
        if self.radio == Radio::Rf5111 {
            if self.mode == MODE_11B {
                self.set_bits(r::TXCFG, r::TXCFG_B_MODE);
            } else {
                self.clear_bits(r::TXCFG, r::TXCFG_B_MODE);
            }
        }
        self.set_channel(freq)?;
        self.write(r::PHY_ACT, r::PHY_ACT_ENABLE);
        // 周波数が落ち着くまで待つ
        let delay = self.read(r::PHY_RX_DELAY) & r::PHY_RX_DELAY_M;
        let delay = if self.mode == MODE_11B { (delay << 2) / 22 } else { delay / 10 };
        api::delay_us(100 + delay as u64);
        let tst1 = self.read(r::PHY_TST1);
        self.write(r::PHY_TST1, r::PHY_TST1_TXHOLD);
        for _ in 0..=20 {
            if self.read(r::PHY_ADC_TEST) & 0x10 == 0 {
                break;
            }
            api::delay_us(200);
        }
        self.write(r::PHY_TST1, tst1);
        self.set_bits(r::PHY_AGCCTL, r::PHY_AGCCTL_CAL | r::PHY_AGCCTL_NF);
        if self.mode != MODE_11B {
            self.write_bits(r::PHY_IQ, r::PHY_IQ_CAL_NUM_LOG_MAX, r::PHY_IQ_CAL_NUM_LOG_MAX_S, 15);
            self.set_bits(r::PHY_IQ, r::PHY_IQ_RUN);
        }
        if !self.wait_for(r::PHY_AGCCTL, r::PHY_AGCCTL_CAL, 0) {
            api::log(&[api::LogPart::Text(b"ath5k: gain calibration timed out")]);
        }
        Ok(())
    }

    // 時々呼ぶ較正（I/Q のずれと雑音の大きさ）
    pub fn calibrate(&mut self) {
        self.iq_calibrate();
        self.update_noise_floor();
    }

    fn iq_calibrate(&self) {
        if self.mode == MODE_11B || self.read(r::PHY_IQ) & r::PHY_IQ_RUN != 0 {
            return;
        }
        let (mut corr, mut i_pwr, mut q_pwr) = (0u32, 0u32, 0u32);
        for _ in 0..=10 {
            corr = self.read(r::PHY_IQRES_CAL_CORR);
            i_pwr = self.read(r::PHY_IQRES_CAL_PWR_I);
            q_pwr = self.read(r::PHY_IQRES_CAL_PWR_Q);
            if i_pwr != 0 && q_pwr != 0 {
                break;
            }
        }
        let i_coffd = (((i_pwr >> 1) + (q_pwr >> 1)) >> 7) as i32;
        let q_coffd = (q_pwr >> 7) as i32;
        if i_coffd == 0 || q_coffd < 2 {
            return;
        }
        let i_coff = ((corr as i32).wrapping_neg() / i_coffd).clamp(-32, 31);
        let q_coff = ((i_pwr / q_coffd as u32) as i32 - 128).clamp(-16, 15);
        self.write_bits(r::PHY_IQ, r::PHY_IQ_CORR_Q_I_COFF, r::PHY_IQ_CORR_Q_I_COFF_S, i_coff as u32);
        self.write_bits(r::PHY_IQ, r::PHY_IQ_CORR_Q_Q_COFF, r::PHY_IQ_CORR_Q_Q_COFF_S, q_coff as u32);
        self.set_bits(r::PHY_IQ, r::PHY_IQ_CORR_ENABLE);
        self.write_bits(r::PHY_IQ, r::PHY_IQ_CAL_NUM_LOG_MAX, r::PHY_IQ_CAL_NUM_LOG_MAX_S, 15);
        self.set_bits(r::PHY_IQ, r::PHY_IQ_RUN);
    }

    fn update_noise_floor(&mut self) {
        if self.read(r::PHY_AGCCTL) & r::PHY_AGCCTL_NF != 0 {
            return;
        }
        let raw = ms(self.read(r::PHY_NF), r::PHY_NF_MINCCA_PWR, r::PHY_NF_MINCCA_PWR_S);
        let mut nf = ((raw << 23) as i32 >> 23) as i16; // 9 bit の符号つき
        if nf > self.ee.noise_floor_thr[self.mode] {
            nf = -95;
        }
        self.nf_at = (self.nf_at + 1) % self.nf_hist.len();
        self.nf_hist[self.nf_at] = nf;
        let mut sorted = self.nf_hist;
        sorted.sort_unstable();
        let nf = sorted[(sorted.len() - 1) / 2];
        self.noise_floor = nf;
        let mut val = self.read(r::PHY_NF) & !r::PHY_NF_M;
        val |= ((nf * 2) as i32 as u32) & r::PHY_NF_M;
        self.write(r::PHY_NF, val);
        let agc = self.read(r::PHY_AGCCTL) & !(r::PHY_AGCCTL_NF_EN | r::PHY_AGCCTL_NF_NOUPDATE);
        self.write(r::PHY_AGCCTL, agc | r::PHY_AGCCTL_NF);
        self.wait_for(r::PHY_AGCCTL, r::PHY_AGCCTL_NF, 0);
        let val = (val & !r::PHY_NF_M) | (((-50i32 * 2) as u32) & r::PHY_NF_M);
        self.write(r::PHY_NF, val);
        self.set_bits(r::PHY_AGCCTL, r::PHY_AGCCTL_NF_EN | r::PHY_AGCCTL_NF_NOUPDATE | r::PHY_AGCCTL_NF);
    }
}
