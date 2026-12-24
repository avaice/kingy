//! フレームが並んでいるだけのファイル（MP3・ADTS）
use crate::frames::{CHUNK, read};
use crate::mp3::Header;
use alloc::vec::Vec;
use mp4::Source;

pub const HEADER: usize = 7; // 先頭を見分けるのに要る大きさ（ADTS）
const MAX_FREE: usize = 6000; // ビットレートの書かれていないフレームの大きさの上限（640kbps・8kHz で 5760）

/// 並んでいるフレームで変わらないもの
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Mp3 { lsf: bool, rate_index: usize, free: usize },
    Adts { config: [u8; 2] },
}

impl Key {
    /// 先頭がフレームなら、その大きさも返す
    fn parse(data: &[u8], free: usize) -> Option<(Self, usize)> {
        if let Some(header) = Header::parse(data, free) {
            let Header { lsf, rate_index, size, .. } = header;
            return Some((Self::Mp3 { lsf, rate_index, free }, size));
        }
        let &[0xFF, b, c, d, e, f, g, ..] = data else { return None };
        let (rate, channels) = (c >> 2 & 15, (c & 1) << 2 | d >> 6);
        let size = (d as usize & 3) << 11 | (e as usize) << 3 | f as usize >> 5;
        // 1 フレームに複数のブロックがあるものには対応しない
        if b & 0xF6 != 0xF0 || rate > 12 || size <= adts_header(data) || g & 3 != 0 {
            return None;
        }
        Some((Self::Adts { config: [((c >> 6) + 1) << 3 | rate >> 1, (rate & 1) << 7 | channels << 3] }, size))
    }

    /// 先頭が同じ種類のフレームなら、その大きさ
    pub fn matches(self, data: &[u8]) -> Option<usize> {
        let free = if let Self::Mp3 { free, .. } = self { free } else { 0 };
        Self::parse(data, free).filter(|&(key, _)| key == self).map(|(_, size)| size)
    }

    /// フレームの先頭の、デコーダーに渡さない部分の大きさ
    pub fn skip(self, frame: &[u8]) -> usize {
        if let Self::Adts { .. } = self { adts_header(frame) } else { 0 }
    }

    /// data の先頭から 3 つ続けてフレームがあるか、ファイルの終わりまでフレームが続く
    fn repeats(self, data: &[u8], last: bool) -> bool {
        let mut at = 0;
        for _ in 0..3 {
            let Some(rest) = data.get(at..) else { return false };
            match self.matches(rest) {
                Some(size) => at += size,
                None => {
                    let end = rest.is_empty() || rest.starts_with(b"TAG") || rest.starts_with(b"APETAGEX");
                    return at > 0 && last && end;
                }
            }
        }
        true
    }
}

fn adts_header(data: &[u8]) -> usize {
    if data[1] & 1 == 1 { 7 } else { 9 }
}

/// data の先頭からフレームが続いていれば、その種類
pub fn find(data: &[u8], last: bool) -> Option<Key> {
    let Some((key, size)) = Key::parse(data, 0) else { return find_free(data, last) };
    if key.repeats(data, last) {
        return Some(key);
    }
    // 曲の長さの情報のフレームにだけ、ビットレートが書いてあることがある
    let free = find_free(data.get(size..)?, last)?;
    free.matches(data).map(|_| free)
}

/// ビットレートの書かれていないフレームの大きさを、次のフレームまでの距離から求める
fn find_free(data: &[u8], last: bool) -> Option<Key> {
    let same = |a: u8, b: u8| a & !2 == b & !2; // パディングの有無だけは変わる
    let header = Header::parse(data, 1).filter(|_| data[2] >> 4 == 0)?;
    (header.data_start()..MAX_FREE).find_map(|size| {
        let next = data.get(size..size + 3)?;
        if next[..2] != data[..2] || !same(next[2], data[2]) {
            return None;
        }
        let (key, _) = Key::parse(data, size - (data[2] >> 1 & 1) as usize)?;
        key.repeats(data, last).then_some(key)
    })
}

/// 続けて調べたフレーム
pub struct Run {
    pub first: usize, // 最初のフレームの番号
    pub at: u64,      // 次に調べる位置
    pub done: bool,   // ファイルの最後まで調べた
    offsets: Vec<u32>,
}

impl Run {
    pub fn new(first: usize, at: u64) -> Self {
        Self { first, at, done: false, offsets: Vec::new() }
    }

    pub fn end(&self) -> usize {
        self.first + self.offsets.len()
    }

    pub fn offset(&self, frame: usize) -> Option<u32> {
        self.offsets.get(frame.checked_sub(self.first)?).copied()
    }

    /// frame から次のフレームまでの大きさ
    pub fn size(&self, frame: usize) -> usize {
        self.offset(frame).zip(self.offset(frame + 1)).map_or(0, |(at, next)| (next - at) as usize)
    }

    /// other の最初のフレームも調べてあれば、その本当の番号と other での番号の差
    pub fn find(&self, other: &Self) -> Option<isize> {
        let Some(&at) = other.offsets.first() else { return self.done.then_some(0) };
        let index = self.offsets.partition_point(|&offset| offset < at);
        (index < self.offsets.len() || self.done).then(|| index as isize - other.first as isize)
    }

    /// frame から後ろは、もうない
    pub fn cut(&mut self, frame: usize) {
        self.offsets.truncate(frame - self.first);
        self.done = true;
    }

    /// 続きを少し調べる。位置は start から数える。読めなければ false
    pub fn scan(&mut self, source: &dyn Source, key: Key, start: u64) -> bool {
        if self.done {
            return true;
        }
        let data = read(source, self.at, CHUNK);
        let last = self.at + data.len() as u64 >= source.len();
        if !last && data.len() < CHUNK {
            return false;
        }
        let (mut i, mut ended) = (0, last);
        // ファイルの途中から調べるときは、先頭がフレームとは限らない
        let mut inside = self.first == 0 || !self.offsets.is_empty();
        while i + HEADER <= data.len() {
            if let Some(size) = key.matches(&data[i..]).filter(|_| inside) {
                let at = self.at + i as u64;
                let offset = u32::try_from(at - start).ok().filter(|_| at + size as u64 <= source.len());
                let Some(offset) = offset else {
                    ended = true; // 途中で切れている（か、4 GB を超えた）
                    break;
                };
                self.offsets.push(offset);
                i += size;
                continue;
            }
            // 壊れているか、別のものが挟まっている。次の 2 つ続くフレームを探す
            let next = (i + inside as usize..data.len()).find(|&next| match key.matches(&data[next..]) {
                Some(size) if next + size + HEADER <= data.len() => key.matches(&data[next + size..]).is_some(),
                Some(size) => !last || next + size == data.len(),
                None => false,
            });
            inside = true;
            i = next.unwrap_or(data.len() - if last { 0 } else { HEADER - 1 });
        }
        self.at += i as u64;
        self.done = ended;
        true
    }
}

/// 最初のフレームに音の代わりに入っている、曲の長さの情報（Xing・VBRI）
pub struct Tag {
    pub frames: Option<usize>,
    pub trim: Option<(usize, usize)>, // 曲の前後の余分なサンプル数
    size: usize,                      // この情報の入ったフレームの大きさ
    bytes: Option<u64>,               // 音のデータの大きさ（この情報も含む）
    toc: Option<[u8; 100]>,           // 曲の i% の位置が、データの何/256 か
}

impl Tag {
    pub fn parse(header: &Header, data: &[u8]) -> Option<Self> {
        let size = header.size;
        let frame = data.get(..size)?;
        let number = |at: usize| Some(u32::from_be_bytes(*frame.get(at..)?.first_chunk()?) as usize);
        let at = 4 + header.side_size();
        if frame.get(36..40) == Some(b"VBRI") {
            let bytes = number(36 + 10).map(|bytes| bytes as u64);
            return Some(Self { frames: number(36 + 14), trim: None, size, bytes, toc: None });
        }
        let variable = match frame.get(at..at + 4)? {
            b"Xing" => true,
            b"Info" => false,
            _ => return None,
        };
        let flags = number(at + 4)?;
        let sizes = [4, 4, 100, 4]; // フレームの数・大きさ・目次・品質
        let place =
            |field: usize| at + 8 + (0..field).filter(|bit| flags >> bit & 1 != 0).map(|bit| sizes[bit]).sum::<usize>();
        let field = |field: usize| (flags >> field & 1 != 0).then(|| place(field));
        let trim = match frame.get(place(4)..place(4) + 24) {
            Some(tag) if tag[0] != 0 => {
                let (delay, padding) =
                    ((tag[21] as usize) << 4 | tag[22] as usize >> 4, (tag[22] as usize & 15) << 8 | tag[23] as usize);
                Some((delay, padding))
            }
            _ => None,
        };
        let toc = field(2).filter(|_| variable).and_then(|at| frame.get(at..)?.first_chunk().copied());
        Some(Self {
            frames: field(0).and_then(number),
            trim,
            size,
            bytes: field(1).and_then(number).map(|bytes| bytes as u64),
            toc: toc.filter(|toc| toc.is_sorted() && toc[50] > 0),
        })
    }

    /// frame の、ファイルの中でのだいたいの位置。start は、この情報の次のフレームの位置
    pub fn position(&self, frame: usize, start: u64) -> Option<u64> {
        let total = self.frames.filter(|&total| frame < total)? as u64;
        let bytes = self.bytes.filter(|&bytes| bytes > self.size as u64)?;
        let Some(toc) = &self.toc else {
            return Some(start + (bytes - self.size as u64) * frame as u64 / total);
        };
        let percent = frame as u64 * 100 * 256 / total;
        let (index, part) = ((percent / 256) as usize, percent % 256);
        let low = toc[index] as u64;
        let high = toc.get(index + 1).map_or(256, |&high| high as u64);
        Some(start - self.size as u64 + bytes * (low * 256 + (high - low) * part) / 65_536)
    }
}
