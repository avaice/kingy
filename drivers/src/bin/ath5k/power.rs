// AR5212 の送信の強さ。EEPROM の較正値から表を作る。Linux の ath5k（ISC ライセンス）の手順をもとにしている
//   Copyright (c) 2004-2007 Reyk Floeter <reyk@openbsd.org>
//   Copyright (c) 2006-2009 Nick Kossifidis <mickflemm@gmail.com>
//   Copyright (c) 2007-2008 Jiri Slaby <jirislaby@gmail.com>
//   Copyright (c) 2008-2009 Felix Fietkau <nbd@openwrt.org>
//   Permission to use, copy, modify, and distribute this software for any
//   purpose with or without fee is hereby granted, provided that the above
//   copyright notice and this permission notice appear in all copies.
use crate::eeprom::{Curve, Pier};
use crate::hw::Hw;
use crate::regs as r;

const TABLE_SIZE: usize = 64;

// 2 点の間を直線でつなぐ（ath5k と同じく 16bit の整数で計算する）
fn interpolate(target: i16, xl: i16, xr: i16, yl: i16, yr: i16) -> i16 {
    if xl == xr || yl == yr {
        return yl;
    }
    let ratio = ((100 * yr as i32 - 100 * yl as i32) / (xr as i32 - xl as i32)) as i16;
    (yl as i32 + (ratio as i32 * (target as i32 - xl as i32) / 100)) as i16
}

fn linear_pcdac_min(l: &Curve, r: &Curve) -> i16 {
    if l.step[0] == l.step[1] || r.step[0] == r.step[1] {
        return l.pwr[0].max(r.pwr[0]);
    }
    let low = |c: &Curve| {
        if c.pwr[0] == c.pwr[1] {
            return c.pwr[0];
        }
        let mut p = c.pwr[0];
        loop {
            p -= 1;
            let v = interpolate(p, c.pwr[0], c.pwr[1], c.step[0] as i16, c.step[1] as i16) as i8;
            if v <= 1 || p < -512 {
                return p;
            }
        }
    };
    low(l).max(low(r))
}

fn create_curve(mut pmin: i16, mut pmax: i16, c: &Curve, table: &mut [u8; TABLE_SIZE], linear: bool) {
    if c.points < 2 {
        return;
    }
    let mut pwr_i = 2 * pmin;
    if linear {
        pwr_i = pmin;
        pmin = 0;
        pmax = 63;
    }
    let (mut i0, mut i1) = (0, 1);
    let span = (pmax.wrapping_sub(pmin)) as u16 as usize;
    for i in 0..TABLE_SIZE.min(span + 1) {
        if pwr_i > c.pwr[i1] && i1 < c.points - 1 {
            i0 += 1;
            i1 += 1;
        }
        table[i] = interpolate(pwr_i, c.pwr[i0], c.pwr[i1], c.step[i0] as i16, c.step[i1] as i16) as u8;
        pwr_i += 2;
    }
}

fn surrounding<T>(items: &[T], freq: impl Fn(&T) -> u16, target: u16) -> (usize, usize) {
    if items.is_empty() {
        return (0, 0);
    }
    let max = items.len() - 1;
    if target < freq(&items[0]) {
        return (0, 0);
    }
    if target > freq(&items[max]) {
        return (max, max);
    }
    for (i, item) in items.iter().enumerate() {
        if freq(item) == target {
            return (i, i);
        }
        if target < freq(item) {
            return (i - 1, i);
        }
    }
    (max, max)
}

impl Hw {
    pub fn txpower(&mut self, freq: u32) {
        let mode = self.mode;
        let linear = self.ee.linear;
        let target = freq as i16;
        let n = self.ee.n_piers[mode].clamp(1, 3);
        let piers: [Pier; 3] = self.ee.piers[mode];
        let (li, ri) = surrounding(&piers[..n], |p| p.freq, freq as u16);
        let (pl, pr) = (&piers[li], &piers[ri]);
        let gains = self.ee.pd_gains[mode].clamp(1, 2);
        let mut table_min = [0i16; 2];
        let mut table_max = [0i16; 2];
        self.tmp_l = [[0; 64]; 2];
        self.tmp_r = [[0; 64]; 2];
        for pdg in 0..gains {
            let (cl, cr) = (&pl.curves[pdg], &pr.curves[pdg]);
            if cl.points == 0 || cr.points == 0 {
                continue;
            }
            let last_l = cl.pwr[cl.points - 1];
            let last_r = cr.pwr[cr.points - 1];
            if linear {
                table_min[pdg] = cl.pwr[0].min(cr.pwr[0]);
                table_max[pdg] = last_l.max(last_r);
                if !(gains > 1 && pdg == 0) {
                    table_min[pdg] = linear_pcdac_min(cl, cr);
                    if table_max[pdg] - table_min[pdg] > 126 {
                        table_min[pdg] = table_max[pdg] - 126;
                    }
                }
            } else {
                table_min[pdg] = cl.pwr[0].min(cr.pwr[0]) / 2;
                table_max[pdg] = last_l.max(last_r) / 2;
            }
            create_curve(table_min[pdg], table_max[pdg], cl, &mut self.tmp_l[pdg], linear);
            if li == ri {
                continue;
            }
            create_curve(table_min[pdg], table_max[pdg], cr, &mut self.tmp_r[pdg], linear);
            let span = (table_max[pdg].wrapping_sub(table_min[pdg])) as u16 as usize;
            for i in 0..span.min(TABLE_SIZE) {
                self.tmp_l[pdg][i] = interpolate(
                    target,
                    pl.freq as i16,
                    pr.freq as i16,
                    self.tmp_l[pdg][i] as i16,
                    self.tmp_r[pdg][i] as i16,
                ) as u8;
            }
        }
        self.txp_min_pwr = interpolate(target, pl.freq as i16, pr.freq as i16, pl.min_pwr, pr.min_pwr);
        self.txp_max_pwr = interpolate(target, pl.freq as i16, pr.freq as i16, pl.max_pwr, pr.max_pwr);
        if linear {
            self.combine_linear(&table_min, &table_max, gains);
            self.txp_offset = 64 - table_max[0] / 2;
        } else {
            self.fill_pwr_to_pcdac(&table_min, &table_max);
            self.txp_min_idx = 0;
            self.txp_offset = 0;
        }
        // 表を書く
        for i in 0..TABLE_SIZE / 2 {
            let a = (((self.txp_table[2 * i] as u32) << 8) | 0xff) & 0xffff;
            let b = (((self.txp_table[2 * i + 1] as u32) << 8) | 0xff) & 0xffff;
            self.write(r::PHY_PCDAC_TXPOWER_BASE + ((i as u32) << 2), a | (b << 16));
        }
        self.rate_powertable(freq as u16);
    }

    fn fill_pwr_to_pcdac(&mut self, table_min: &[i16; 2], table_max: &[i16; 2]) {
        let tmp = &self.tmp_l[0];
        let min_pwr = table_min[0];
        let max_pwr = table_max[0];
        let last = ((max_pwr - min_pwr).max(0) as usize).min(TABLE_SIZE - 1);
        let (p0, pn) = (tmp[0], tmp[last]);
        let mut out = 0;
        for _ in 0..min_pwr.clamp(0, TABLE_SIZE as i16) {
            self.txp_table[out] = p0;
            out += 1;
        }
        let mut pwr = min_pwr;
        let mut i = 0;
        while pwr <= max_pwr && out < TABLE_SIZE && i < TABLE_SIZE {
            self.txp_table[out] = tmp[i];
            out += 1;
            i += 1;
            pwr += 1;
        }
        while out < TABLE_SIZE {
            self.txp_table[out] = pn;
            out += 1;
        }
    }

    fn combine_linear(&mut self, table_min: &[i16; 2], table_max: &[i16; 2], curves: usize) {
        let (mid, max_idx, min_idx, mut edge, mut cur) = if curves > 1 {
            let min_idx = if table_max[0] - table_min[1] > 126 { table_max[0] - 126 } else { table_min[1] };
            (table_max[1] - table_min[1] - 1, (table_max[0] - table_min[0]) / 2, min_idx, 0x40u8, 0)
        } else {
            (0, (table_max[0] - table_min[0]) / 2, table_min[0], 0, 0)
        };
        self.txp_min_idx = min_idx / 2;
        let get = |t: &[[u8; 64]; 2], c: usize, p: i32| if (0..64).contains(&p) { t[c][p as usize] } else { 0 };
        let mut pwr = max_idx as i32;
        let mut i = 63i32;
        while i >= 0 {
            if edge == 0x40 && (2 * pwr <= (table_max[1] - table_min[0]) as i32 || pwr == 0) {
                edge = 0;
                cur = 1;
                pwr = (mid / 2) as i32;
            }
            let v = get(&self.tmp_l, cur, pwr);
            if v < 1 && edge == 0 {
                while i >= 0 {
                    self.txp_table[i as usize] = if i < 63 { self.txp_table[i as usize + 1] } else { 0 };
                    i -= 1;
                }
                break;
            }
            self.txp_table[i as usize] = (v | edge).min(126);
            pwr -= 1;
            i -= 1;
        }
    }

    fn rate_powertable(&mut self, freq: u16) {
        let mode = self.mode;
        let n = self.ee.rate_pwr_num[mode];
        let (t6, t36, t48, t54) = if n == 0 {
            (63, 63, 63, 63)
        } else {
            let rp = &self.ee.rate_pwr[mode][..n];
            let (li, ri) = surrounding(rp, |p| p.freq, freq);
            let (l, rr) = (&rp[li], &rp[ri]);
            let f = |a: u16, b: u16| interpolate(freq as i16, l.freq as i16, rr.freq as i16, a as i16, b as i16) as u16;
            (f(l.t6to24, rr.t6to24), f(l.t36, rr.t36), f(l.t48, rr.t48), f(l.t54, rr.t54))
        };
        // 上限は 63（0.5dB 単位）。較正の最大値を超えない
        let max_pwr = ((63u16 * 2).min(self.txp_max_pwr.max(0) as u16)) / 2;
        let mut rates = [0u16; 16];
        for rate in rates.iter_mut().take(5) {
            *rate = max_pwr.min(t6);
        }
        rates[5] = rates[0].min(t36);
        rates[6] = rates[0].min(t48);
        rates[7] = rates[0].min(t54);
        rates[8] = rates[0].min(t6);
        rates[9] = rates[0].min(t36);
        rates[10] = rates[0].min(t36);
        rates[11] = rates[0].min(t48);
        rates[12] = rates[0].min(t48);
        rates[13] = rates[0].min(t54);
        rates[14] = rates[0].min(t54);
        rates[15] = rates[0].min(t6);
        for (i, rate) in rates.iter().enumerate() {
            self.rate_power[i] = (*rate as i16 + self.txp_offset).clamp(0, 63);
        }
        let p = |i: usize, shift: u32| ((self.rate_power[i] as u32) & 0x3f) << shift;
        self.write(r::PHY_TXPOWER_RATE1, p(3, 24) | p(2, 16) | p(1, 8) | p(0, 0));
        self.write(r::PHY_TXPOWER_RATE2, p(7, 24) | p(6, 16) | p(5, 8) | p(4, 0));
        self.write(r::PHY_TXPOWER_RATE3, p(10, 24) | p(9, 16) | p(15, 8) | p(8, 0));
        self.write(r::PHY_TXPOWER_RATE4, p(14, 24) | p(13, 16) | p(12, 8) | p(11, 0));
        self.write(r::PHY_TXPOWER_RATE_MAX, 63);
    }
}
