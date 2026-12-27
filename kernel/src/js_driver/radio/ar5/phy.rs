// AR5212 の無線部（周波数、利得、較正、アンテナ）。Linux の ath5k（ISC ライセンス）の手順をもとにしている
//   Copyright (c) 2004-2007 Reyk Floeter <reyk@openbsd.org>
//   Copyright (c) 2006-2009 Nick Kossifidis <mickflemm@gmail.com>
//   Copyright (c) 2007-2008 Jiri Slaby <jirislaby@gmail.com>
//   Copyright (c) 2008-2009 Felix Fietkau <nbd@openwrt.org>
//   Permission to use, copy, modify, and distribute this software for any
//   purpose with or without fee is hereby granted, provided that the above
//   copyright notice and this permission notice appear in all copies.
use super::hw::{Hw, MODE_11B, Radio, ms};
use super::regs as r;
use crate::js_driver::radio::api;

impl Hw {
    pub fn phy_init(&mut self, freq: u32) -> Result<(), &'static [u8]> {
        let plan = super::plan();
        let &(low, high, timing) = plan
            .tuning
            .iter()
            .zip(plan.channels())
            .find(|(_, (ch, _, _))| super::frequency(*ch) == freq)
            .map(|(values, _)| values)
            .ok_or(b"bad channel".as_slice())?;
        self.txpower(freq);
        if self.mode != MODE_11B {
            self.write_bits(
                r::PHY_TIMING_3,
                r::PHY_TIMING_3_DSC_MAN | r::PHY_TIMING_3_DSC_EXP,
                0,
                timing,
            );
        }
        for (i, &(addr, value)) in plan.banks[..plan.bank_len].iter().enumerate() {
            if i == 63 {
                api::delay_us(1);
            }
            if i == 64 {
                api::delay_us(1000);
                if self.radio == Radio::Rf5111 && self.mode != MODE_11B {
                    self.write_bits(
                        r::PHY_FRAME_CTL,
                        r::PHY_FRAME_CTL_TX_CLIP,
                        r::PHY_FRAME_CTL_TX_CLIP_S,
                        4,
                    );
                }
            }
            self.write(addr, value);
        }
        if self.radio == Radio::Rf5111 {
            if self.mode == MODE_11B {
                self.set_bits(r::TXCFG, r::TXCFG_B_MODE);
            } else {
                self.clear_bits(r::TXCFG, r::TXCFG_B_MODE);
            }
        }
        self.write(r::RF_BUFFER, low);
        self.write(
            if self.radio == Radio::Rf5111 {
                r::RF_BUFFER_CONTROL_3
            } else {
                r::RF_BUFFER_CONTROL_5
            },
            high,
        );
        self.set_bits(r::PHY_CCKTXCTL, r::PHY_CCKTXCTL_WORLD);
        self.write(r::PHY_ACT, r::PHY_ACT_ENABLE);
        // 周波数が落ち着くまで待つ
        let delay = self.read(r::PHY_RX_DELAY) & r::PHY_RX_DELAY_M;
        let delay = if self.mode == MODE_11B {
            (delay << 2) / 22
        } else {
            delay / 10
        };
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
            self.write_bits(
                r::PHY_IQ,
                r::PHY_IQ_CAL_NUM_LOG_MAX,
                r::PHY_IQ_CAL_NUM_LOG_MAX_S,
                15,
            );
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
        self.write_bits(
            r::PHY_IQ,
            r::PHY_IQ_CORR_Q_I_COFF,
            r::PHY_IQ_CORR_Q_I_COFF_S,
            i_coff as u32,
        );
        self.write_bits(
            r::PHY_IQ,
            r::PHY_IQ_CORR_Q_Q_COFF,
            r::PHY_IQ_CORR_Q_Q_COFF_S,
            q_coff as u32,
        );
        self.set_bits(r::PHY_IQ, r::PHY_IQ_CORR_ENABLE);
        self.write_bits(
            r::PHY_IQ,
            r::PHY_IQ_CAL_NUM_LOG_MAX,
            r::PHY_IQ_CAL_NUM_LOG_MAX_S,
            15,
        );
        self.set_bits(r::PHY_IQ, r::PHY_IQ_RUN);
    }

    fn update_noise_floor(&mut self) {
        if self.read(r::PHY_AGCCTL) & r::PHY_AGCCTL_NF != 0 {
            return;
        }
        let raw = ms(
            self.read(r::PHY_NF),
            r::PHY_NF_MINCCA_PWR,
            r::PHY_NF_MINCCA_PWR_S,
        );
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
        self.set_bits(
            r::PHY_AGCCTL,
            r::PHY_AGCCTL_NF_EN | r::PHY_AGCCTL_NF_NOUPDATE | r::PHY_AGCCTL_NF,
        );
    }
}
