//! ファイルのどこに何番目のフレームがあるか。先頭から少しずつ調べる
use crate::mp3::{self, Header};
use alloc::vec::Vec;
use mp4::{Codec, MAX_SAMPLES, Mp4File, Source, Track, TrackKind};

const CHUNK: usize = 64 << 10; // 一度に読む大きさ
const SEARCH: u64 = 1 << 20; // 最初のフレームをここまで探す
const MAX_MOOF: u64 = 16 << 20; // これより大きい moof は壊れている
const HEADER: usize = 7; // 先頭を見分けるのに要る大きさ（ADTS）

pub enum Format {
    Mp3(Header),
    Aac(Vec<u8>), // AudioSpecificConfig
}

pub struct Frames {
    pub format: Format,
    pub samples: usize, // 1 フレームのサンプル数
    pub skip: usize,    // 曲が始まるまでの、余分なサンプル数
    pub failed: bool,   // ファイルを読めなかった（USB を抜いたなど）
    place: Place,
    count: usize,         // 見つけたフレームの数
    done: bool,           // 最後まで調べた
    start: u64,           // 最初のフレームの位置
    at: u64,              // 次に調べる位置
    end: u64,             // ファイルの大きさ
    total: Option<usize>, // ファイルに書いてあるフレームの数
    tail: usize,          // 曲が終わった後の、余分なサンプル数
    limit: usize,         // ファイルに書いてある曲の長さ
    window: Vec<u8>,      // 読んだファイルの一部
    window_at: u64,
}

enum Place {
    /// フレームが並んでいるファイル（MP3・ADTS）。start からの位置
    Stream(Key, Vec<u32>),
    Table(Track),
    /// 断片化 MP4。フレームの位置と大きさ
    Fragments(Track, Vec<(u64, u16)>),
}

/// 並んでいるフレームで変わらないもの
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Mp3 { lsf: bool, rate_index: usize },
    Adts { config: [u8; 2] },
}

impl Key {
    /// 先頭がフレームなら、その大きさも返す
    fn parse(data: &[u8]) -> Option<(Self, usize)> {
        if let Some(header) = Header::parse(data) {
            let Header { lsf, rate_index, size, .. } = header;
            return Some((Self::Mp3 { lsf, rate_index }, size));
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

    fn matches(self, data: &[u8]) -> Option<usize> {
        Self::parse(data).filter(|&(key, _)| key == self).map(|(_, size)| size)
    }
}

fn adts_header(data: &[u8]) -> usize {
    if data[1] & 1 == 1 { 7 } else { 9 }
}

fn read(source: &dyn Source, at: u64, len: usize) -> Vec<u8> {
    let mut data = alloc::vec![0; source.len().saturating_sub(at).min(len as u64) as usize];
    let mut have = 0;
    while have < data.len() {
        match source.read_at(at + have as u64, &mut data[have..]) {
            0 => break,
            count => have += count,
        }
    }
    data.truncate(have);
    data
}

impl Frames {
    pub fn open(source: &dyn Source) -> Option<Self> {
        let mut at = 0;
        // 曲名や画像（ID3v2）を飛ばす
        loop {
            let head = read(source, at, 10);
            match head[..] {
                [b'I', b'D', b'3', _, _, flags, a, b, c, d] if (a | b | c | d) < 0x80 => {
                    let size = [a, b, c, d].iter().fold(0, |size, &x| size << 7 | x as u64);
                    at += 10 + size + if flags & 0x10 != 0 { 10 } else { 0 };
                }
                _ => break,
            }
        }
        if read(source, at, 8).get(4..) == Some(b"ftyp") {
            return Self::open_mp4(source);
        }
        let end = at + SEARCH;
        while at < end {
            let data = read(source, at, CHUNK);
            let last = at + data.len() as u64 >= source.len();
            let found = (0..data.len()).find_map(|i| Some((i, first(&data[i..], last)?)));
            if let Some((i, key)) = found {
                return Self::open_stream(source, key, at + i as u64, &data[i..]);
            }
            if last || data.is_empty() {
                return None;
            }
            at += CHUNK as u64 / 2;
        }
        None
    }

    fn new(format: Format, samples: usize, place: Place) -> Self {
        Self {
            format,
            samples,
            skip: 0,
            failed: false,
            place,
            count: 0,
            done: false,
            start: 0,
            at: 0,
            end: 0,
            total: None,
            tail: 0,
            limit: usize::MAX,
            window: Vec::new(),
            window_at: 0,
        }
    }

    fn open_stream(source: &dyn Source, key: Key, at: u64, data: &[u8]) -> Option<Self> {
        let place = Place::Stream(key, Vec::new());
        let mut frames = match key {
            Key::Adts { config } => Self::new(Format::Aac(config.to_vec()), aac::FRAME_LEN, place),
            Key::Mp3 { .. } => {
                let header = Header::parse(data)?;
                Self::new(Format::Mp3(header), header.samples(), place)
            }
        };
        frames.start = at;
        if let Format::Mp3(header) = &frames.format
            && let Some(info) = Info::parse(header, data)
        {
            frames.start += header.size as u64;
            frames.total = info.frames;
            if let Some((delay, padding)) = info.trim {
                // 復号でも 529 サンプル遅れる
                frames.skip = delay + 529;
                frames.tail = padding.saturating_sub(529);
            }
        }
        frames.at = frames.start;
        frames.scan(source);
        (frames.count > 0).then_some(frames)
    }

    fn open_mp4(source: &dyn Source) -> Option<Self> {
        let moov = Mp4File::open(source).ok()?.moov;
        let track = moov
            .tracks
            .into_iter()
            .find(|track| track.kind == TrackKind::Audio && matches!(track.codec, Codec::Aac { .. }))?;
        let Codec::Aac { asc, .. } = &track.codec else { return None };
        let rate = aac::parse_asc(asc).ok()?.sample_rate;
        let format = Format::Aac(asc.clone());
        let convert = |time: u64, scale: u32| {
            (time as u128 * rate as u128 / scale.max(1) as u128).min(u32::MAX as u128 / 4) as usize
        };
        // 編集リストは、曲の前後の余分な音を表す
        let skip = convert(track.edit_media_time() as u64, track.timescale);
        let limit = match track.edits.iter().filter(|edit| edit.media_time >= 0).collect::<Vec<_>>()[..] {
            [edit] if edit.segment_duration > 0 => convert(edit.segment_duration, moov.timescale),
            _ => usize::MAX,
        };
        let mut frames = if track.table.is_empty() {
            Self::new(format, aac::FRAME_LEN, Place::Fragments(track, Vec::new()))
        } else {
            let count = track.table.len();
            Self { count, done: true, ..Self::new(format, aac::FRAME_LEN, Place::Table(track)) }
        };
        (frames.skip, frames.limit) = (skip, limit);
        while frames.count == 0 && !frames.done && !frames.failed {
            frames.scan(source);
        }
        (frames.count > 0).then_some(frames)
    }

    /// 曲の長さ（サンプル数）。最後まで調べるまでは、調べた所までの割合で見積もる
    pub fn length(&self) -> usize {
        let count = match self.total {
            _ if self.done => self.count,
            Some(total) => total.max(self.count + 1),
            None => (self.count as u64 * (self.end - self.start) / (self.at - self.start).max(1)) as usize + 1,
        };
        (count * self.samples).saturating_sub(self.skip + self.tail).min(self.limit)
    }

    /// sample の入ったフレームを読めるか、もうフレームがなければ true
    pub fn ready(&self, sample: usize) -> bool {
        self.done || sample / self.samples < self.count
    }

    /// 復号を始めるフレーム。frame の音が正しくなるだけ前に戻る
    pub fn lead(&self, frame: usize) -> usize {
        let frame = frame.min(self.count);
        let mut first = frame.saturating_sub(1);
        if let Place::Stream(Key::Mp3 { .. }, offsets) = &self.place {
            const SIDE: usize = 38; // 音のデータでない部分の、最大の大きさ
            let mut have = 0;
            while have < mp3::RESERVOIR && first > 0 && frame - first < 40 {
                first -= 1;
                have += ((offsets[first + 1] - offsets[first]) as usize).saturating_sub(SIDE);
            }
        }
        first
    }

    /// 続きを少し調べる。最後まで調べ終わっているか、読めなければ true
    pub fn scan(&mut self, source: &dyn Source) -> bool {
        self.failed = false;
        if self.done {
            return true;
        }
        self.end = source.len();
        if let Place::Fragments(..) = self.place {
            self.failed = self.scan_fragment(source).is_none();
            return self.done || self.failed;
        }
        let data = read(source, self.at, CHUNK);
        let last = self.at + data.len() as u64 >= self.end;
        self.failed = !last && data.len() < CHUNK;
        if self.failed {
            return true;
        }
        match &mut self.place {
            Place::Table(_) | Place::Fragments(..) => self.done = true,
            Place::Stream(key, offsets) => {
                let (mut i, mut ended) = (0, last);
                while i + HEADER <= data.len() {
                    if let Some(size) = key.matches(&data[i..]) {
                        let at = self.at + i as u64;
                        let offset = u32::try_from(at - self.start).ok().filter(|_| at + size as u64 <= source.len());
                        let Some(offset) = offset else {
                            ended = true; // 途中で切れている（か、4 GB を超えた）
                            break;
                        };
                        offsets.push(offset);
                        i += size;
                        continue;
                    }
                    // 壊れているか、別のものが挟まっている。次の 2 つ続くフレームを探す
                    let next = (i + 1..data.len()).find(|&next| match key.matches(&data[next..]) {
                        Some(size) if next + size + HEADER <= data.len() => key.matches(&data[next + size..]).is_some(),
                        Some(size) => !last || next + size == data.len(),
                        None => false,
                    });
                    i = next.unwrap_or(data.len() - if last { 0 } else { HEADER - 1 });
                }
                self.count = offsets.len();
                self.at += i as u64;
                self.done = ended;
            }
        }
        self.done
    }

    /// 断片化 MP4 の箱を、フレームの入った mdat を 1 つ過ぎるまで調べる。読めなければ None
    fn scan_fragment(&mut self, source: &dyn Source) -> Option<()> {
        let Place::Fragments(track, places) = &mut self.place else { return Some(()) };
        for _ in 0..64 {
            let head = read(source, self.at, 16);
            if self.at + 8 > self.end {
                self.done = true;
                break;
            }
            let number = |at: usize| Some(u32::from_be_bytes(*head.get(at..)?.first_chunk()?) as u64);
            let kind = head.get(4..8)?;
            let (header, size) = match number(0)? {
                0 => (8, self.end - self.at), // ファイルの最後まで
                1 => (16, number(8)? << 32 | number(12)?),
                size => (8, size),
            };
            if size < header || size > self.end - self.at || (kind == b"moof" && size > MAX_MOOF) {
                self.done = true; // 途中で切れているか、壊れている
                break;
            }
            if kind == b"moof" {
                let data = read(source, self.at, size as usize);
                if (data.len() as u64) < size {
                    return None;
                }
                if places.is_empty() {
                    self.start = self.at;
                }
                // 壊れた moof は飛ばす
                let _ = fragment(&data[header as usize..], self.at, self.end, track, places);
                self.count = places.len();
            }
            self.at += size;
            if kind == b"mdat" && self.count > 0 {
                break;
            }
        }
        Some(())
    }

    /// index 番目のフレームを out に読む。もうないか、読めなければ false
    pub fn read(&mut self, source: &dyn Source, index: usize, out: &mut Vec<u8>) -> bool {
        out.clear();
        if index >= self.count {
            return false;
        }
        let (at, len) = match &self.place {
            Place::Fragments(_, places) => (places[index].0, places[index].1 as usize),
            Place::Table(track) => match track.table.info(index) {
                Some(info) => (info.offset, (info.size as usize).min(CHUNK)), // AAC のフレームは 6 KB まで
                None => return false,
            },
            Place::Stream(_, offsets) => (self.start + offsets[index] as u64, HEADER),
        };
        let mut len = len;
        let stream = matches!(self.place, Place::Stream(..));
        if stream && let Some((_, size)) = self.load(source, at, len).and_then(Key::parse) {
            len = size;
        }
        let Some(data) = self.load(source, at, len) else {
            if at + len as u64 > source.len() {
                self.count = index; // ファイルが途中で切れている
                self.done = true;
            } else {
                self.failed = true;
            }
            return false;
        };
        let from = if stream && Header::parse(data).is_none() { adts_header(data) } else { 0 };
        out.extend_from_slice(&data[from.min(len)..]);
        true
    }

    fn load(&mut self, source: &dyn Source, at: u64, len: usize) -> Option<&[u8]> {
        let inside = at >= self.window_at && at + len as u64 <= self.window_at + self.window.len() as u64;
        if !inside {
            self.window = read(source, at, CHUNK.max(len));
            self.window_at = at;
        }
        let from = (at - self.window_at) as usize;
        self.window.get(from..from + len)
    }
}

/// 箱を (種類, 中身) に分ける。壊れていたら、そこで終わる
fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    core::iter::from_fn(move || {
        let size = u32::from_be_bytes(*data.first_chunk()?) as usize;
        let (this, rest) = data.split_at_checked(size).filter(|_| size >= 8)?;
        data = rest;
        Some((&this[4..8], &this[8..]))
    })
}

/// moof（ISO/IEC 14496-12 8.8）の中身から、track のフレームの位置を places に足す
fn fragment(moof: &[u8], at: u64, end: u64, track: &Track, places: &mut Vec<(u64, u16)>) -> Option<()> {
    let mut next = at; // 位置が書いていないデータは、前のデータの続きにある
    for (_, traf) in boxes(moof).filter(|(kind, _)| *kind == b"traf") {
        let mut base = next;
        let mut default = track.trex.size;
        let mut ours = false;
        for (kind, data) in boxes(traf) {
            let mut fields = data.chunks_exact(4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]));
            let mut field = || fields.next();
            match kind {
                b"tfhd" => {
                    let flags = field()?;
                    ours = field()? == track.id;
                    if flags & 0x1 != 0 {
                        base = (field()? as u64) << 32 | field()? as u64;
                    } else if flags & 0x2_0000 != 0 {
                        base = at;
                    }
                    next = base;
                    for flag in [0x2, 0x8] {
                        if flags & flag != 0 {
                            field()?;
                        }
                    }
                    if flags & 0x10 != 0 {
                        default = field()?;
                    }
                }
                b"trun" => {
                    let flags = field()?;
                    let count = field()?;
                    if flags & 0x1 != 0 {
                        next = base.checked_add_signed(field()? as i32 as i64)?;
                    }
                    if flags & 0x4 != 0 {
                        field()?;
                    }
                    for _ in 0..count {
                        let mut size = default;
                        for flag in [0x100, 0x200, 0x400, 0x800] {
                            if flags & flag != 0 {
                                let value = field()?;
                                if flag == 0x200 {
                                    size = value;
                                }
                            }
                        }
                        let after = next.checked_add(size as u64).filter(|&after| size > 0 && after <= end)?;
                        if ours {
                            if places.len() >= MAX_SAMPLES as usize {
                                return None;
                            }
                            places.push((next, u16::try_from(size).ok()?));
                        }
                        next = after;
                    }
                }
                _ => {}
            }
        }
    }
    Some(())
}

/// data の先頭から 3 つ続けてフレームがあるか、ファイルの終わりまでフレームが続けば、その形式
fn first(data: &[u8], last: bool) -> Option<Key> {
    let (key, _) = Key::parse(data)?;
    let mut at = 0;
    for _ in 0..3 {
        match key.matches(data.get(at..)?) {
            Some(size) => at += size,
            None => {
                let rest = &data[at..];
                return (last && (rest.is_empty() || rest.starts_with(b"TAG") || rest.starts_with(b"APETAGEX")))
                    .then_some(key);
            }
        }
    }
    Some(key)
}

/// 最初のフレームに音の代わりに入っている、曲の長さの情報（Xing・VBRI）
struct Info {
    frames: Option<usize>,
    trim: Option<(usize, usize)>, // 曲の前後の余分なサンプル数
}

impl Info {
    fn parse(header: &Header, data: &[u8]) -> Option<Self> {
        let frame = data.get(..header.size)?;
        let number = |at: usize| Some(u32::from_be_bytes(*frame.get(at..)?.first_chunk()?) as usize);
        let at = 4 + header.side_size();
        if frame.get(36..40) == Some(b"VBRI") {
            return Some(Self { frames: number(36 + 14), trim: None });
        }
        if !matches!(frame.get(at..at + 4)?, b"Xing" | b"Info") {
            return None;
        }
        let flags = number(at + 4)?;
        let sizes = [4, 4, 100, 4]; // フレームの数・大きさ・目次・品質
        let tag = at + 8 + (0..4).filter(|bit| flags >> bit & 1 != 0).map(|bit| sizes[bit]).sum::<usize>();
        let trim = match frame.get(tag..tag + 24) {
            Some(tag) if tag[0] != 0 => {
                let (delay, padding) =
                    ((tag[21] as usize) << 4 | tag[22] as usize >> 4, (tag[22] as usize & 15) << 8 | tag[23] as usize);
                Some((delay, padding))
            }
            _ => None,
        };
        Some(Self { frames: if flags & 1 != 0 { number(at + 8) } else { None }, trim })
    }
}
