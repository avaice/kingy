//! 上位のビットから読む。終わりを過ぎたら 0 が続く
pub struct Bits<'a> {
    data: &'a [u8],
    pub pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// 次の 32 ビット（進まない）
    pub fn peek(&self) -> u32 {
        let at = self.pos / 8;
        let mut bytes = [0; 8];
        if let Some(rest) = self.data.get(at..) {
            let len = rest.len().min(8);
            bytes[..len].copy_from_slice(&rest[..len]);
        }
        (u64::from_be_bytes(bytes) << (self.pos % 8) >> 32) as u32
    }

    /// count（0〜32）ビット読む
    pub fn read(&mut self, count: usize) -> u32 {
        let value = (self.peek() as u64 >> (32 - count)) as u32;
        self.pos += count;
        value
    }

    pub fn flag(&mut self) -> bool {
        self.read(1) != 0
    }
}
