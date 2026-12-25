//! WAV・MP3・AAC・ALAC・MIDI を鳴らす（kingy.audio）。音源へは View の tick ごとに続きを渡す
//!
//! open(path) → null か、開けなかった理由（"read"・"memory"・"format"・"bank"・"device"）
//! play() / pause() / seek(秒) / state() → { position, length（秒）, playing, seeking, failed（ファイルを読めずに止まった）, frame, kind（"wav"・"mp3"・"aac"・"alac"・"midi"） }
//! volume() → { value, max, muted } / setVolume(value)（system/config/audio.ini にも書く） / save() → 今の音量を system/config/audio.ini に書く
//! channels() → MIDI のチャンネルごとの様子 16 個 { used, program, level（0〜255）, volume, expression, pan（-63〜63）, reverb, chorus,
//!   modulation, bend（-8192〜8191）, sustain, notes（鳴っている鍵。鍵 32k〜32k+31 が notes[k] のビット） }。
//!   state().frame が変わったときだけ中身が変わる
use crate::api::Static;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ops::Range;
use i3engine_js::builtins;
use i3engine_js::{R, Value, Vm};
use kingy::{AUDIO_RATE, audio_queued, audio_stop, audio_write, read_file, read_file_at};
use kingygm::{BANK_LIMIT, BANK_PATH, Bank, ChannelView, Playback, Song, View};
use music::{Music, Source};
use web::binding::str_arg;

const FRAME: usize = 4;                      // 音源に渡す1サンプル（16bit × 左右）
const CHUNK: usize = 2048;                   // 一度に渡すサンプル数
const AHEAD: usize = AUDIO_RATE / 2 * FRAME; // 音源に0.5秒ぶんを先に渡す
const VIEWS: usize = 32;                     // 音源に先に渡した分の表示を、鳴り始めるまで取っておく数
const FRAMES_PER_SECOND: usize = 20;         // チャンネルの様子を切り替える回数
const REST_MS: f64 = 20.0;                   // 鳴らす間に眠る時間の上限

enum Sound {
    Wav(Wav),
    Music(Box<Music>),
    Midi(Playback),
}

// 開いたまま少しずつ読むファイル
struct File {
    path: String,
    size: usize,
}

impl Source for File {
    fn len(&self) -> u64 {
        self.size as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> usize {
        read_file_at(&self.path, offset as usize, buf).unwrap_or(0)
    }
}

fn read(path: &str, limit: usize) -> Result<Vec<u8>, &'static str> {
    let size = read_file(path, &mut []).filter(|&size| size <= limit).ok_or("read")?;
    let mut file = Vec::new();
    file.try_reserve_exact(size).map_err(|_| "memory")?;
    file.resize(size, 0);
    if read_file(path, &mut file) != Some(size) {
        return Err("read");
    }
    Ok(file)
}

impl Sound {
    fn load(path: &str) -> Result<Self, &'static str> {
        let source = File { path: path.into(), size: read_file(path, &mut []).ok_or("read")? };
        let mut head = [0; 4];
        if source.read_at(0, &mut head) < source.size.min(head.len()) {
            return Err("read");
        }
        if !matches!(&head, b"RIFF" | b"MThd") {
            return match Music::open(Box::new(source)) {
                Ok(music) => Ok(Self::Music(Box::new(music))),
                Err(music::Error::Read) => Err("read"),
                Err(music::Error::Format) => Err("format"),
            };
        }
        let file = read(path, usize::MAX)?;
        if &head == b"RIFF" {
            return Wav::parse(file).map(Self::Wav).ok_or("format");
        }
        let song = Song::parse(&file).ok_or("format")?;
        drop(file);
        let bank = Bank::parse(&read(BANK_PATH, BANK_LIMIT).map_err(|_| "bank")?).ok_or("bank")?;
        Playback::new(bank, song).map(Self::Midi).ok_or("memory")
    }

    fn length(&self) -> usize {
        match self {
            Self::Wav(wav) => wav.length(),
            Self::Music(music) => music.length(),
            Self::Midi(midi) => midi.length(),
        }
    }

    fn seek(&mut self, frame: usize) -> bool {
        match self {
            Self::Wav(_) => true,
            Self::Music(music) => music.seek(frame),
            Self::Midi(midi) => midi.seek(frame, CHUNK * 2),
        }
    }

    fn render(&mut self, start: usize, chunk: &mut [u8]) -> usize {
        let frames = chunk.chunks_exact_mut(FRAME);
        let write_frame = |frame: &mut [u8], [left, right]: [i16; 2]| {
            frame[..2].copy_from_slice(&left.to_le_bytes());
            frame[2..].copy_from_slice(&right.to_le_bytes());
        };
        match self {
            Self::Wav(wav) => {
                for (offset, frame) in frames.enumerate() {
                    write_frame(frame, wav.output(start + offset));
                }
                chunk.len()
            }
            Self::Music(music) => {
                let mut mix = [[0; 2]; CHUNK];
                let mix = &mut mix[..frames.len()];
                if !music.render(start, mix) {
                    return 0;
                }
                for (frame, &samples) in frames.zip(&*mix) {
                    write_frame(frame, samples);
                }
                chunk.len()
            }
            Self::Midi(midi) => {
                let mut mix = [[0; 2]; CHUNK];
                let mix = &mut mix[..frames.len()];
                let count = midi.render(mix);
                for (frame, &samples) in frames.zip(&mix[..count]) {
                    write_frame(frame, samples);
                }
                count * FRAME
            }
        }
    }
}

// WAV ファイルの中の音
struct Wav {
    file: Vec<u8>,
    data: Range<usize>, // file の中で、音が入っている範囲
    float: bool,        // 32bit の小数（そうでなければ整数）
    channels: usize,
    rate: usize, // 1秒あたりのサンプル数
    bytes: usize, // 音1つの大きさ（1 = 8bit、2 = 16bit、…）
}

impl Wav {
    // 「名前 4byte・大きさ 4byte・中身」のかたまりから、形式（fmt）と音（data）を探す
    fn parse(file: Vec<u8>) -> Option<Self> {
        let number = |at: usize, len: usize| {
            let mut bytes = [0; 4];
            bytes[..len].copy_from_slice(file.get(at..at + len)?);
            Some(u32::from_le_bytes(bytes) as usize)
        };
        if file.get(..4)? != b"RIFF" || file.get(8..12)? != b"WAVE" {
            return None;
        }
        let mut format = None;
        let mut at = 12;
        let (data, (kind, channels, rate, bits)) = loop {
            let (size, body) = (number(at + 4, 4)?, at + 8);
            match file.get(at..at + 4)? {
                b"fmt " => {
                    let kind = match number(body, 2)? {
                        0xFFFE => number(body + 24, 2)?, // 拡張形式は、本当の種類が後ろに書いてある
                        kind => kind,
                    };
                    format = Some((kind, number(body + 2, 2)?, number(body + 4, 4)?, number(body + 14, 2)?));
                }
                b"data" => break (body..body.saturating_add(size).min(file.len()), format?),
                _ => {}
            }
            at = body.checked_add(size)?.checked_add(size % 2)?; // 奇数のときは、1byte 詰めてある
        };
        let float = match (kind, bits) {
            (1, 8 | 16 | 24 | 32) => false, // 整数
            (3, 32) => true,                // 小数
            _ => return None,
        };
        let sound = Self { file, data, float, channels, rate, bytes: bits / 8 };
        (channels > 0 && rate > 0 && sound.frames() > 0).then_some(sound)
    }

    // ファイルに入っているサンプル数
    fn frames(&self) -> usize {
        self.data.len() / (self.channels * self.bytes)
    }

    // 48kHz にしたときのサンプル数
    fn length(&self) -> usize {
        (self.frames() as u64 * AUDIO_RATE as u64 / self.rate as u64) as usize
    }

    // frame 番目の、channel 番目の音（16bit にそろえる）
    fn sample(&self, frame: usize, channel: usize) -> i64 {
        let at = self.data.start + (frame * self.channels + channel) * self.bytes;
        let s = &self.file[at..at + self.bytes];
        match (self.float, self.bytes) {
            (true, _) => (f32::from_le_bytes([s[0], s[1], s[2], s[3]]).clamp(-1.0, 1.0) * 32767.0) as i64,
            (false, 1) => (s[0] as i64 - 128) << 8, // 8bit は 0〜255 で、128 が無音
            (false, n) => i16::from_le_bytes([s[n - 2], s[n - 1]]) as i64, // 上位 16bit を使う
        }
    }

    // 48kHz にしたときの frame 番目の（左, 右）。ファイルのサンプルの間は、前後から直線で補う
    fn output(&self, frame: usize) -> [i16; 2] {
        let position = frame as u64 * self.rate as u64;
        let index = (position / AUDIO_RATE as u64) as usize;
        let part = (position % AUDIO_RATE as u64) as i64;
        let next = (index + 1).min(self.frames() - 1);
        let right = (self.channels > 1) as usize; // モノラルは、左右に同じ音を出す
        [0, right].map(|channel| {
            let (a, b) = (self.sample(index, channel), self.sample(next, channel));
            (a + (b - a) * part / AUDIO_RATE as i64) as i16
        })
    }
}

// channels() で渡す状態。再生位置に合わせて、先に作っておいた View から更新する
struct Display {
    used: u16,
    info: [ChannelView; 16],
    notes: [u128; 16],
    levels: [u8; 16],
    pending_hits: [u128; 16],
    pending_levels: [u8; 16],
    held: [u128; 16],
}

impl Display {
    fn new(used: u16) -> Self {
        let empty = ChannelView { volume: 100, expression: 127, reverb: 23, ..ChannelView::default() };
        Self { used, info: [empty; 16], notes: [0; 16], levels: [0; 16], pending_hits: [0; 16], pending_levels: [0; 16], held: [0; 16] }
    }

    // 再生位置に届いた View を取り込む。表示に出すのは commit のとき
    fn take(&mut self, view: &View) {
        for (index, channel) in view.channels.iter().enumerate() {
            self.info[index] = *channel;
            self.held[index] = channel.held;
            self.pending_hits[index] |= channel.hit;
            self.pending_levels[index] = self.pending_levels[index].max(channel.level);
        }
    }

    // 画面に出す音を、取り込んだ分に切り替える。音量はすぐには消えず、少しずつ下げる
    fn commit(&mut self) {
        for index in 0..16 {
            self.notes[index] = self.held[index] | self.pending_hits[index];
            let fallen = self.levels[index].saturating_sub(self.levels[index] / 4 + 8);
            self.levels[index] = fallen.max(self.pending_levels[index]);
            self.pending_hits[index] = 0;
            self.pending_levels[index] = 0;
        }
    }

    // 鳴っている音を消す（止めたときや、シークしたとき）
    fn silence(&mut self) {
        self.notes = [0; 16];
        self.levels = [0; 16];
        self.held = [0; 16];
        self.pending_hits = [0; 16];
        self.pending_levels = [0; 16];
    }

    fn json(&self) -> String {
        let mut out = String::from("[");
        for index in 0..16 {
            let info = &self.info[index];
            let notes = self.notes[index];
            let word = |k: u32| (notes >> (32 * k)) as u32;
            out.push_str(&format!(
                r#"{}{{"used":{},"program":{},"level":{},"volume":{},"expression":{},"pan":{},"reverb":{},"chorus":{},"modulation":{},"bend":{},"sustain":{},"notes":[{},{},{},{}]}}"#,
                if index == 0 { "" } else { "," },
                self.used >> index & 1 != 0, info.program, self.levels[index], info.volume, info.expression, info.pan,
                info.reverb, info.chorus, info.modulation, info.bend, info.sustain, word(0), word(1), word(2), word(3)
            ));
        }
        out.push(']');
        out
    }
}

struct Player {
    sound: Sound,
    next: usize, // 次に音源へ渡すサンプル（48kHz で数える）
    playing: bool,
    seeking: bool,
    scanning: bool, // 長さを調べている途中
    ended: bool,  // 最後まで鳴らした
    failed: bool, // ファイルを読めずに止まった。もう一度鳴らすと、続きから読み直す
    shown: usize,
    chunk: Vec<u8>,
    pending: Range<usize>,          // 一部しかキューに入らなかった PCM は次に渡す
    views: VecDeque<(usize, View)>, // 音源に渡した分の表示（渡した最初のサンプルと一緒に）
    display: Display,
    frame: u32, // display を変えた回数
}

impl Player {
    // いま鳴っている位置（48kHz で数えたサンプル）
    fn position(&self) -> usize {
        self.next.saturating_sub(audio_queued().unwrap_or(0) / FRAME)
    }

    // 音源に渡したまま鳴っていない分を捨てて、at から続けるようにする
    fn jump(&mut self, at: usize) {
        audio_stop();
        self.next = at;
        self.ended = false;
        self.failed = false;
        self.pending = 0..0;
        self.views.clear();
        self.display.silence();
        self.frame += 1;
        self.seeking = match &mut self.sound {
            Sound::Wav(_) => false,
            Sound::Music(music) => !music.seek(at),
            Sound::Midi(midi) => at < midi.length() && at != midi.position(),
        };
    }

    fn finished(&self) -> bool {
        !self.playing && self.next >= self.sound.length()
    }

    // ファイルを読めなければ、その位置で止める
    fn check(&mut self) {
        if matches!(&self.sound, Sound::Music(music) if music.failed()) {
            (self.failed, self.playing, self.seeking) = (true, false, false);
        }
    }

    // 音源に続きを渡す。tick の間隔が空いても途切れないよう、AHEAD まで続けて渡す
    fn pump(&mut self) {
        if self.seeking && self.sound.seek(self.next) {
            self.seeking = false;
        }
        self.scanning = false;
        if let Sound::Music(music) = &mut self.sound
            && !self.failed
        {
            self.scanning = !music.scan(); // 長さと、鳴らしている位置を確かめる
            self.next = self.next.saturating_add_signed(music.take_shift());
        }
        self.check();
        // 最後まで鳴らした後に本当の長さが分かっても、最後のままにする
        self.next = if self.ended { self.sound.length() } else { self.next.min(self.sound.length()) };
        let mut queued = audio_queued().unwrap_or(0);
        while self.playing && !self.seeking && self.next < self.sound.length() && queued < AHEAD {
            if self.pending.is_empty() {
                let frames = CHUNK.min(self.sound.length() - self.next);
                self.pending = 0..self.sound.render(self.next, &mut self.chunk[..frames * FRAME]);
                self.check();
                if let Sound::Midi(midi) = &mut self.sound {
                    if self.views.len() == VIEWS {
                        self.views.pop_front();
                    }
                    self.views.push_back((self.next, midi.view()));
                }
            }
            let written = audio_write(&self.chunk[self.pending.clone()]).unwrap_or(0);
            self.pending.start += written;
            self.next += written / FRAME;
            if written == 0 || !self.pending.is_empty() {
                break; // 機器のバッファがいっぱい
            }
            queued = audio_queued().unwrap_or(0);
        }
        if self.playing && self.next >= self.sound.length() && queued == 0 {
            (self.playing, self.ended) = (false, true);
        }
        if !matches!(self.sound, Sound::Midi(_)) {
            return;
        }
        // 鳴り始めた分の表示を取り込んで、決まった間隔で切り替える
        let position = self.position();
        while self.views.front().is_some_and(|(start, _)| *start <= position) {
            if let Some((_, view)) = self.views.pop_front() {
                self.display.take(&view);
            }
        }
        let shown = position * FRAMES_PER_SECOND / AUDIO_RATE;
        if shown != self.shown {
            self.display.commit();
            self.frame += 1;
        }
        self.shown = shown;
    }
}

static PLAYER: Static<Option<Player>> = Static(UnsafeCell::new(None));

// 音源に続きを渡す。View の tick ごとに呼ぶ
pub fn pump() {
    if let Some(player) = PLAYER.get() {
        player.pump();
    }
}

// 次に pump が要るまでの時間（ms）
pub fn rest() -> f64 {
    match PLAYER.get() {
        Some(player) if player.seeking || player.scanning => 0.0,
        Some(player) if player.playing => REST_MS,
        _ => f64::INFINITY,
    }
}

fn channels(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    match PLAYER.get() {
        Some(player) => Ok(vm.new_str(&player.display.json())),
        None => Ok(Value::NULL),
    }
}

fn open(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    crate::api::require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    if PLAYER.get().take().is_some() {
        audio_stop();
    }
    let loaded = if audio_queued().is_none() { Err("device") } else { Sound::load(&path) };
    let sound = match loaded {
        Ok(sound) => sound,
        Err(reason) => return Ok(vm.new_str(reason)),
    };
    let used = if let Sound::Midi(midi) = &sound { midi.used_channels() } else { 0 };
    let mut chunk = Vec::new();
    if chunk.try_reserve_exact(CHUNK * FRAME).is_err() {
        return Ok(vm.new_str("memory"));
    }
    chunk.resize(CHUNK * FRAME, 0);
    *PLAYER.get() = Some(Player {
        sound, next: 0, playing: false, seeking: false, scanning: false, ended: false, failed: false, shown: 0, chunk, pending: 0..0,
        views: VecDeque::with_capacity(VIEWS), display: Display::new(used), frame: 0,
    });
    Ok(Value::NULL)
}

fn play(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    if let Some(player) = PLAYER.get() {
        if !player.playing {
            let position = player.position();
            player.playing = true;
            player.jump(if position >= player.sound.length() { 0 } else { position }); // 最後まで鳴らした後は、最初から
        }
    }
    Ok(Value::UNDEFINED)
}

fn pause(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    if let Some(player) = PLAYER.get() {
        if player.playing {
            let position = player.position();
            player.playing = false;
            player.jump(position);
        }
    }
    Ok(Value::UNDEFINED)
}

fn seek(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let seconds = vm.to_number(builtins::arg(args, 0))?;
    if let Some(player) = PLAYER.get() {
        let length = player.sound.length();
        let at = if seconds.is_nan() || seconds <= 0.0 { 0 } else { ((seconds * AUDIO_RATE as f64) as usize).min(length) };
        player.jump(at);
    }
    Ok(Value::UNDEFINED)
}

// 状態を JSON で返す（kingy.audio.state が読む）
fn state(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let Some(player) = PLAYER.get() else { return Ok(Value::NULL) };
    let length = player.sound.length();
    let position = if player.finished() { length } else { player.position().min(length) };
    let seconds = |frames: usize| frames as f64 / AUDIO_RATE as f64;
    let kind = match &player.sound {
        Sound::Wav(_) => "wav",
        Sound::Music(music) => music.kind(),
        Sound::Midi(_) => "midi",
    };
    let json = format!(
        r#"{{"position":{},"length":{},"playing":{},"seeking":{},"failed":{},"frame":{},"kind":"{}"}}"#,
        seconds(position), seconds(length), player.playing, player.seeking, player.failed, player.frame, kind
    );
    Ok(vm.new_str(&json))
}

fn volume(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let (value, max) = kingy::volume();
    Ok(vm.new_str(&format!(r#"{{"value":{value},"max":{max},"muted":{}}}"#, kingy::muted())))
}

fn set_volume(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    crate::api::require(vm, kingy::Permission::Write)?;
    let value = vm.to_number(builtins::arg(args, 0))?;
    let max = kingy::volume().1;
    if value.is_finite() {
        kingy::set_volume((value.max(0.0) as usize).min(max));
        let _ = kingy::save_volume();
    }
    Ok(Value::UNDEFINED)
}

fn save_volume(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    crate::api::require(vm, kingy::Permission::Write)?;
    Ok(Value::bool(kingy::save_volume().is_some()))
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "audioOpen", 1, open);
    builtins::method(vm, natives, "audioPlay", 0, play);
    builtins::method(vm, natives, "audioPause", 0, pause);
    builtins::method(vm, natives, "audioSeek", 1, seek);
    builtins::method(vm, natives, "audioState", 0, state);
    builtins::method(vm, natives, "audioChannels", 0, channels);
    builtins::method(vm, natives, "volume", 0, volume);
    builtins::method(vm, natives, "setVolume", 1, set_volume);
    builtins::method(vm, natives, "saveVolume", 0, save_volume);
}
