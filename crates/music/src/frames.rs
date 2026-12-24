//! ファイルのどこに何番目のフレームがあるか。先頭から少しずつ調べる
use crate::alac;
use crate::mp3::{self, Header};
use crate::stream::{HEADER, Key, Run, Tag, find};
use alloc::vec::Vec;
use mp4::{Codec, MAX_SAMPLES, Mp4File, Source, Track, TrackKind};

pub const CHUNK: usize = 64 << 10; // 一度に読む大きさ
const SEARCH: u64 = 1 << 20; // 最初のフレームをここまで探す
const MAX_MOOF: u64 = 16 << 20; // これより大きい moof は壊れている
const MAX_FRAME: u32 = 1 << 20;
const LEAD: usize = 40; // 音が正しくなるまでに要る、前のフレームの数の上限
const NEAR: u64 = 1 << 20; // 移動する先がここまでなら、間も調べる

pub enum Format {
    Mp3(Header),
    Aac(Vec<u8>),  // AudioSpecificConfig
    Alac(Vec<u8>), // ALACSpecificConfig
}

pub struct Frames {
    pub format: Format,
    pub samples: usize, // 1 フレームのサンプル数
    pub skip: usize,    // 曲が始まるまでの、余分なサンプル数
    pub failed: bool,   // ファイルを読めなかった（USB を抜いたなど）
    place: Place,
    count: usize, // 見つけたフレームの数
    done: bool,   // 最後まで調べた
    start: u64,   // 最初のフレームの位置
    at: u64,      // 次に調べる位置
    end: u64,     // ファイルの大きさ
    tail: usize,  // 曲が終わった後の、余分なサンプル数
    limit: usize, // ファイルに書いてある曲の長さ
    /// ファイルに書いてある skip と limit（時間, 1 秒の長さ）
    times: [Option<(u64, u32)>; 2],
    tag: Option<Tag>,
    window: Vec<u8>, // 読んだファイルの一部
    window_at: u64,
}

enum Place {
    /// フレームが並んでいるファイル（MP3・ADTS）。先頭から調べた分と、まだ調べていない所へ移動した後に調べた分
    Stream(Key, Run, Option<Run>),
    Table(Track),
    /// 断片化 MP4。フレームの位置と大きさ
    Fragments(Track, Vec<(u64, u32)>),
}

pub fn read(source: &dyn Source, at: u64, len: usize) -> Vec<u8> {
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
            let found = (0..data.len()).find_map(|i| Some((i, find(&data[i..], last)?)));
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
            tail: 0,
            limit: usize::MAX,
            times: [None; 2],
            tag: None,
            window: Vec::new(),
            window_at: 0,
        }
    }

    fn open_stream(source: &dyn Source, key: Key, at: u64, data: &[u8]) -> Option<Self> {
        let mut start = at;
        let (format, samples, tag) = match key {
            Key::Adts { config } => (Format::Aac(config.to_vec()), aac_samples(&config)?, None),
            Key::Mp3 { free, .. } => {
                let header = Header::parse(data, free)?;
                (Format::Mp3(header), header.samples(), Tag::parse(&header, data))
            }
        };
        if tag.is_some() {
            start += key.matches(data)? as u64;
        }
        let mut frames = Self::new(format, samples, Place::Stream(key, Run::new(0, start), None));
        if let Some((delay, padding)) = tag.as_ref().and_then(|tag| tag.trim) {
            // 復号でも 529 サンプル遅れる
            frames.skip = delay + 529;
            frames.tail = padding.saturating_sub(529);
        }
        (frames.tag, frames.start, frames.at) = (tag, start, start);
        frames.scan(source);
        (frames.count > 0).then_some(frames)
    }

    fn open_mp4(source: &dyn Source) -> Option<Self> {
        let moov = Mp4File::open(source).ok()?.moov;
        let known = |track: &Track| matches!(track.codec, Codec::Aac { .. } | Codec::Alac { .. });
        let track = moov.tracks.into_iter().find(|track| track.kind == TrackKind::Audio && known(track))?;
        let (format, samples, end) = match &track.codec {
            Codec::Aac { asc, .. } => (Format::Aac(asc.clone()), aac_samples(asc)?, None),
            Codec::Alac { config } => {
                // 最後のフレームは短い
                let end = (track.duration > 0).then_some((track.duration, track.timescale));
                (Format::Alac(config.clone()), alac::Decoder::new(config)?.frame_len, end)
            }
            _ => return None,
        };
        // 編集リストは、曲の前後の余分な音を表す
        let skip = Some((track.edit_media_time() as u64, track.timescale));
        let limit = match track.edits.iter().filter(|edit| edit.media_time >= 0).collect::<Vec<_>>()[..] {
            [edit] if edit.segment_duration > 0 => Some((edit.segment_duration, moov.timescale)),
            _ => end,
        };
        let mut frames = if track.table.is_empty() {
            Self::new(format, samples, Place::Fragments(track, Vec::new()))
        } else {
            let count = track.table.len();
            Self { count, done: true, ..Self::new(format, samples, Place::Table(track)) }
        };
        frames.times = [skip, limit];
        while frames.count == 0 && !frames.done && !frames.failed {
            frames.scan(source);
        }
        (frames.count > 0).then_some(frames)
    }

    /// 復号して分かった、周波数と 1 フレームのサンプル数を使う
    pub fn set_rate(&mut self, rate: u32, samples: usize) {
        self.samples = samples;
        let convert = |(time, scale): (u64, u32), most: usize| {
            (time as u128 * rate as u128 / scale.max(1) as u128).min(most as u128) as usize
        };
        let skip = self.times[0].map(|time| convert(time, u32::MAX as usize / 4));
        let limit = self.times[1].map(|time| convert(time, usize::MAX));
        (self.skip, self.limit) = (skip.unwrap_or(self.skip), limit.unwrap_or(self.limit));
    }

    /// 曲の長さ（サンプル数）。最後まで調べるまでは、調べた所までの割合で見積もる
    pub fn length(&self) -> usize {
        let count = match (&self.place, self.tag.as_ref().and_then(|tag| tag.frames)) {
            (Place::Stream(_, _, Some(run)), _) if run.done => run.end(),
            _ if self.done => self.count,
            (_, Some(total)) => total.max(self.count + 1),
            _ => (self.count as u64 * (self.end - self.start) / (self.at - self.start).max(1)) as usize + 1,
        };
        let count = match &self.place {
            Place::Stream(_, _, Some(run)) if !run.done => count.max(run.end() + 1),
            _ => count,
        };
        (count as u64 * self.samples as u64).saturating_sub((self.skip + self.tail) as u64).min(self.limit as u64)
            as usize
    }

    /// 移動した先から調べた分の、最初のフレーム
    pub fn jumped(&self) -> Option<usize> {
        match &self.place {
            Place::Stream(_, _, jump) => jump.as_ref().map(|run| run.first),
            _ => None,
        }
    }

    fn run(&self, frame: usize) -> Option<&Run> {
        match &self.place {
            Place::Stream(_, all, jump) => Some(jump.as_ref().filter(|run| frame >= run.first).unwrap_or(all)),
            _ => None,
        }
    }

    /// sample の入ったフレームを読めるか、もうフレームがなければ true
    pub fn ready(&self, sample: usize) -> bool {
        let frame = sample / self.samples;
        match self.run(frame) {
            Some(run) => run.done || frame < run.end(),
            None => self.done || frame < self.count,
        }
    }

    /// 復号を始めるフレーム。frame の音が正しくなるだけ前に戻る
    pub fn lead(&self, frame: usize) -> usize {
        let run = self.run(frame);
        let frame = frame.min(run.map_or(self.count, Run::end));
        let lowest = run.map_or(0, |run| run.first);
        // HE-AAC の高い音は、途中からでは設定が送られてくるまで出ない
        let before = if matches!(self.format, Format::Aac(_)) && self.samples > 1024 { 12 } else { 1 };
        let mut first = frame.saturating_sub(before).max(lowest);
        if let (Format::Mp3(_), Some(run)) = (&self.format, run) {
            const SIDE: usize = 38; // 音のデータでない部分の、最大の大きさ
            let mut have = 0;
            while have < mp3::RESERVOIR && first > lowest && frame - first < LEAD {
                first -= 1;
                have += run.size(first).saturating_sub(SIDE);
            }
        }
        first
    }

    /// frame の、ファイルの中でのだいたいの位置
    fn estimate(&self, frame: usize) -> u64 {
        let at = match self.tag.as_ref().and_then(|tag| tag.position(frame, self.start)) {
            Some(at) => at,
            None => self.start + (self.at - self.start) * frame as u64 / self.count.max(1) as u64,
        };
        at.clamp(self.start, self.end)
    }

    /// sample から鳴らせるように、ファイルを少し調べる。鳴らせるか、読めなければ true
    pub fn seek(&mut self, source: &dyn Source, sample: usize) -> bool {
        self.failed = false;
        let frame = sample / self.samples;
        let target = self.estimate(frame);
        let first = frame.saturating_sub(LEAD);
        // フレームの境目より少し前から探す
        let from = self.estimate(first).saturating_sub((self.at - self.start) / self.count.max(1) as u64 / 2);
        let mut steps = NEAR as usize / CHUNK;
        match &mut self.place {
            Place::Stream(_, all, jump) => {
                let near = |run: &Run| run.done || frame < run.end() || target < run.at + NEAR;
                if !jump.as_ref().is_some_and(|run| first >= run.first && near(run)) {
                    *jump = (!near(all)).then(|| Run::new(first, from.max(all.at)));
                }
            }
            _ => steps *= 8, // 断片化 MP4 は、箱の先頭だけを読む
        }
        (0..steps).any(|_| self.ready(sample) || self.advance(source, frame))
    }

    /// 続きを少し調べる。最後まで調べ終わっているか、読めなければ true
    pub fn scan(&mut self, source: &dyn Source) -> bool {
        self.advance(source, 0)
    }

    /// 先頭から調べた分が、移動した先に届いていれば一つにする。移動した先のフレームの番号がいくつ増えたかを返す
    pub fn merge(&mut self) -> Option<isize> {
        let Place::Stream(_, all, jump) = &mut self.place else { return None };
        let shift = all.find(jump.as_ref()?)?;
        *jump = None;
        Some(shift)
    }

    /// frame を調べている所の、続きを少し調べる
    pub fn advance(&mut self, source: &dyn Source, frame: usize) -> bool {
        self.failed = false;
        self.end = source.len();
        match &mut self.place {
            Place::Table(_) => {}
            Place::Fragments(..) if self.done => {}
            Place::Fragments(..) => self.failed = self.scan_fragment(source).is_none(),
            Place::Stream(key, all, jump) => {
                if let Some(run) = jump.as_mut().filter(|run| frame >= run.first) {
                    self.failed = !run.scan(source, *key, self.start);
                    return run.done || self.failed;
                }
                self.failed = !all.scan(source, *key, self.start);
                (self.count, self.at, self.done) = (all.end(), all.at, all.done);
            }
        }
        self.done || self.failed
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
        let place = match &self.place {
            Place::Fragments(_, places) => places.get(index).copied(),
            Place::Table(track) => {
                track.table.info(index).filter(|_| index < self.count).map(|info| (info.offset, info.size))
            }
            Place::Stream(key, ..) => {
                let key = *key;
                let Some(at) = self.run(index).and_then(|run| run.offset(index)) else { return false };
                let at = self.start + at as u64;
                // 大きさは、フレームの先頭に書いてある
                let size = self.load(source, at, HEADER).and_then(|data| key.matches(data)).unwrap_or(HEADER);
                Some((at, size as u32))
            }
        };
        let Some((at, len)) = place else { return false };
        let len = len.min(MAX_FRAME) as usize;
        let Some(data) = self.load(source, at, len) else {
            if at + len as u64 > source.len() {
                // ファイルが途中で切れている
                match &mut self.place {
                    Place::Stream(_, _, Some(run)) if index >= run.first => run.cut(index),
                    place => {
                        if let Place::Stream(_, all, _) = place {
                            all.cut(index);
                        }
                        (self.count, self.done) = (index, true);
                    }
                }
            } else {
                self.failed = true;
            }
            return false;
        };
        out.extend_from_slice(data);
        if let Place::Stream(key, ..) = &self.place {
            out.drain(..key.skip(out).min(len));
        }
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

fn aac_samples(asc: &[u8]) -> Option<usize> {
    Some(aac::Decoder::new(asc).ok()?.frame_len())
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
fn fragment(moof: &[u8], at: u64, end: u64, track: &Track, places: &mut Vec<(u64, u32)>) -> Option<()> {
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
                        let after = next
                            .checked_add(size as u64)
                            .filter(|&after| (1..=MAX_FRAME).contains(&size) && after <= end)?;
                        if ours {
                            if places.len() >= MAX_SAMPLES as usize {
                                return None;
                            }
                            places.push((next, size));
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
