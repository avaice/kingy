//! ハフマン符号を、先頭のビットで引く表にする
use super::bits::Bits;
use super::tables::{CODES, Codes};
use alloc::vec::Vec;

const ROOT: usize = 8; // 最初に引くビット数
const LINK: u32 = 1 << 31;

/// 符号表 1 つ。葉は 長さ << 8 | 値、続きのある所は LINK | 続きのビット数 << 24 | 続きの位置
pub struct Table(Vec<u32>);

impl Table {
    fn new(codes: &Codes) -> Self {
        let mut table = alloc::vec![0; 1 << ROOT];
        let leaf = |index: usize, bits: usize| {
            let value = if codes.size == 1 { index } else { index / codes.size << 4 | index % codes.size };
            (bits << 8 | value) as u32
        };
        let all =
            || codes.codes.iter().zip(codes.bits).map(|(&code, &bits)| (code as usize, bits as usize)).enumerate();
        // 長い符号は、先頭の ROOT ビットごとに、いちばん長いものに合わせた表を足す
        for (_, (code, bits)) in all().filter(|(_, (_, bits))| *bits > ROOT) {
            let entry = &mut table[code >> (bits - ROOT)];
            *entry = (*entry).max((bits - ROOT) as u32);
        }
        for root in 0..1 << ROOT {
            let extra = table[root];
            if extra != 0 {
                table[root] = LINK | extra << 24 | table.len() as u32;
                table.resize(table.len() + (1 << extra), 0);
            }
        }
        for (index, (code, bits)) in all() {
            let (start, spare) = if bits <= ROOT {
                (code << (ROOT - bits), ROOT - bits)
            } else {
                let link = table[code >> (bits - ROOT)];
                let spare = (link >> 24 & 31) as usize - (bits - ROOT);
                ((link & 0xFF_FFFF) as usize + ((code & ((1 << (bits - ROOT)) - 1)) << spare), spare)
            };
            table[start..start + (1 << spare)].fill(leaf(index, bits));
        }
        Self(table)
    }

    /// 符号 1 つを読む。(x, y) の表なら x << 4 | y
    pub fn read(&self, bits: &mut Bits) -> usize {
        let next = bits.peek();
        let mut entry = self.0[(next >> (32 - ROOT)) as usize];
        if entry & LINK != 0 {
            let extra = entry >> 24 & 31;
            entry = self.0[(entry & 0xFF_FFFF) as usize + (next << ROOT >> (32 - extra)) as usize];
        }
        bits.pos += (entry >> 8) as usize;
        (entry & 0xFF) as usize
    }
}

pub fn tables() -> Vec<Table> {
    CODES.iter().map(Table::new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_reads_back() {
        for (codes, table) in CODES.iter().zip(tables()) {
            assert_eq!(codes.bits.iter().map(|&bits| 1 << (19 - bits)).sum::<u32>(), 1 << 19);
            for (index, (&code, &bits)) in codes.codes.iter().zip(codes.bits).enumerate() {
                let data = ((code as u32) << (32 - bits)).to_be_bytes();
                let mut reader = Bits::new(&data);
                let value = table.read(&mut reader);
                assert_eq!(reader.pos, bits as usize);
                assert_eq!(if codes.size == 1 { value } else { (value >> 4) * codes.size + (value & 15) }, index);
            }
        }
    }
}
