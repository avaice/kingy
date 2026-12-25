//! tests/data は、左 440Hz（大きさ 0.4）・右 660Hz（0.3）の音 2 秒を圧縮したもの。lame.mp3 と free.mp3 は LAME が 0.95 倍にしている
//! he.m4a は HE-AAC で、そのことがファイルに書いていない。free.mp3 はビットレートが書いていない
use music::{Error, Music, RATE, Source};
use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

const FILES: [&str; 8] =
    ["lame.mp3", "vbr.mp3", "free.mp3", "tone.aac", "tone.m4a", "fragments.m4a", "he.m4a", "alac.m4a"];

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(name: &str) -> Music {
    Music::open(Box::new(data(name))).unwrap()
}

fn play(music: &mut Music) -> Vec<[i16; 2]> {
    let mut pcm = Vec::new();
    while pcm.len() < music.length() {
        let mut chunk = vec![[0; 2]; 2048.min(music.length() - pcm.len())];
        music.render(pcm.len(), &mut chunk);
        pcm.extend(chunk);
    }
    pcm
}

/// 音を hz の正弦波とみなしたときの（大きさ, 位相, 残りの割合）
fn tone(pcm: &[[i16; 2]], channel: usize, hz: f64) -> (f64, f64, f64) {
    let (mut re, mut im, mut power) = (0.0, 0.0, 0.0);
    for (i, sample) in pcm.iter().enumerate() {
        let value = sample[channel] as f64 / 32768.0;
        let phase = 2.0 * PI * hz * i as f64 / RATE as f64;
        re += value * phase.sin();
        im += value * phase.cos();
        power += value * value;
    }
    let half = pcm.len() as f64 / 2.0;
    let size = (re * re + im * im).sqrt() / half;
    (size, im.atan2(re), 1.0 - size * size * half / power)
}

#[test]
fn tones_come_back() {
    for name in FILES {
        let pcm = play(&mut open(name));
        for (channel, hz, size) in [(0, 440.0, 0.4), (1, 660.0, 0.3)] {
            let (found, _, rest) = tone(&pcm[RATE / 4..RATE / 4 * 7], channel, hz);
            let size = if ["lame.mp3", "free.mp3"].contains(&name) { size * 0.95 } else { size };
            assert!((found - size).abs() < 0.01, "{name} {channel}: {found}");
            assert!(rest < 0.005, "{name} {channel}: {rest}");
        }
    }
}

/// 前後の余分な音が書いてあるファイルは、元の音と同じ位置・同じ長さになる
#[test]
fn trims_encoder_delay() {
    for name in ["lame.mp3", "free.mp3", "tone.m4a", "alac.m4a"] {
        let pcm = play(&mut open(name));
        assert!(pcm.len().abs_diff(2 * RATE) <= 2, "{name}: {}", pcm.len());
        let (_, phase, _) = tone(&pcm[..RATE], 0, 440.0);
        assert!(phase.abs() < 0.02, "{name}: {phase}");
    }
}

#[test]
fn seek_gives_the_same_sound() {
    for name in FILES {
        let pcm = play(&mut open(name));
        for at in [pcm.len() - 1000, 30_000, 0, 1, 77_777, 31_000] {
            let mut music = open(name);
            while !music.seek(at) {}
            let mut chunk = [[0; 2]; 1000];
            music.render(at, &mut chunk);
            for (a, b) in chunk.as_flattened().iter().zip(pcm[at..].as_flattened()) {
                assert!(a.abs_diff(*b) <= 1, "{name} {at}");
            }
        }
    }
}

#[test]
fn length_settles_after_scan() {
    // 大きいファイルは少しずつ調べる。途中の見積もりも、だいたい合っている
    let one = data("vbr.mp3");
    let mut music = Music::open(Box::new(one.repeat(40))).unwrap();
    let exact = open("vbr.mp3").length() * 40;
    assert!(music.length().abs_diff(exact) < exact / 20);
    assert!(!music.scan());
    while !music.scan() {}
    assert!(music.length().abs_diff(exact) < 40);
}

/// 大きいファイルの遠くへは、間を調べずに移動する。位置のずれは、調べ終わるまでに直る
#[test]
fn jumps_far_at_once() {
    for (name, count) in [("vbr.mp3", 130), ("tone.aac", 22)] {
        // 途中に別のものを挟んで、見積もりをずらす
        let file = [data(name).repeat(count), vec![0; 500_000], data(name).repeat(count)].concat();
        let pcm = play(&mut Music::open(Box::new(file.clone())).unwrap());
        let read = Rc::new(Cell::new(0));
        let mut music = Music::open(Box::new(Counted(file, read.clone()))).unwrap();
        let mut at = music.length() / 10 * 7;
        read.set(0);
        assert!(music.seek(at) && read.get() <= 128 << 10, "{name}: {}", read.get());
        let mut chunk = [[0; 2]; 512];
        loop {
            assert!(music.render(at, &mut chunk));
            at += chunk.len();
            let done = music.scan();
            at = at.saturating_add_signed(music.take_shift());
            if done {
                break;
            }
        }
        assert!(music.length().abs_diff(pcm.len()) <= 1);
        music.render(at, &mut chunk);
        for (a, b) in chunk.as_flattened().iter().zip(pcm[at..].as_flattened()) {
            assert!(a.abs_diff(*b) < 1000, "{name} {at}: {a} {b}");
        }
    }
}

/// 読んだ大きさを数えるファイル
struct Counted(Vec<u8>, Rc<Cell<usize>>);
impl Source for Counted {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, at: u64, buf: &mut [u8]) -> usize {
        self.1.set(self.1.get() + buf.len());
        self.0.read_at(at, buf)
    }
}

#[test]
fn skips_tags_and_garbage() {
    let plain = play(&mut open("vbr.mp3"));
    let mut file = b"ID3\x04\0\0\0\0\x01\x00".to_vec();
    file.extend([0xFF; 128]); // タグの中身はフレームと見なさない
    file.extend(b"garbage");
    file.extend(data("vbr.mp3"));
    file.extend(b"TAG");
    file.extend([0; 125]);
    assert!(play(&mut Music::open(Box::new(file)).unwrap()) == plain);
}

#[test]
fn rejects_other_files() {
    for file in [vec![], vec![0; 100_000], vec![0xFF; 100_000], b"RIFF....WAVEfmt ".to_vec(), b"....ftypM4A ".to_vec()]
    {
        assert_eq!(Music::open(Box::new(file)).err(), Some(Error::Format));
    }
}

/// 途中から先を読めないファイル
struct Broken(Vec<u8>, usize);
impl Source for Broken {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, at: u64, buf: &mut [u8]) -> usize {
        let rest = &self.0[self.1.min(at as usize)..self.1];
        let count = rest.len().min(buf.len());
        buf[..count].copy_from_slice(&rest[..count]);
        count
    }
}

/// 開く途中で読めなくなったファイルは、壊れたファイルと区別する
#[test]
fn tells_read_failure_from_format() {
    for name in FILES {
        for readable in [0, 4, 5000] {
            let music = Music::open(Box::new(Broken(data(name), readable)));
            assert_eq!(music.err(), Some(Error::Read), "{name} {readable}");
        }
    }
}

/// 長い曲も、書いてある長さのまま開く
#[test]
fn opens_long_files() {
    let mut file = data("tone.m4a");
    let find = |file: &[u8], kind: &[u8]| file.windows(4).position(|x| x == kind).unwrap();
    let (elst, stts, stsc, stsz) =
        (find(&file, b"elst"), find(&file, b"stts"), find(&file, b"stsc"), find(&file, b"stsz"));
    let mut set = |at: usize, value: u32| file[at..at + 4].copy_from_slice(&value.to_be_bytes());
    let frames = 10 * 3600 * 44_100 / 1024 + 10;
    set(elst + 12, 10 * 3600 * 1000); // ミリ秒
    set(stts + 8, 1);
    set(stts + 12, frames);
    set(stsc + 8, 1);
    set(stsc + 16, frames);
    set(stsz + 8, 256);
    set(stsz + 12, frames);
    assert_eq!(Music::open(Box::new(file)).unwrap().length(), 10 * 3600 * RATE);
}

/// 読めなくできるファイル
struct Unplugged(Vec<u8>, Rc<Cell<bool>>);
impl Source for Unplugged {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, at: u64, buf: &mut [u8]) -> usize {
        if self.1.get() { 0 } else { self.0.read_at(at, buf) }
    }
}

/// 読めない間は止まり、読めるようになれば続きが鳴る
#[test]
fn resumes_after_read_failure() {
    for name in ["vbr.mp3", "tone.aac"] {
        let file = data(name).repeat(40);
        let pcm = play(&mut Music::open(Box::new(file.clone())).unwrap());
        let off = Rc::new(Cell::new(false));
        let mut music = Music::open(Box::new(Unplugged(file, off.clone()))).unwrap();
        let mut chunk = vec![[0; 2]; 2048];
        assert!(music.render(0, &mut chunk));
        off.set(true);
        assert!(music.scan() && music.failed());
        let mut at = 0;
        while music.render(at, &mut chunk) {
            at += chunk.len();
        }
        assert!(at > 0 && at < pcm.len() / 2);
        assert!(!music.render(at, &mut chunk) && music.length() > pcm.len() / 2);
        off.set(false);
        assert!(music.render(at, &mut chunk));
        assert!(chunk == pcm[at..at + 2048], "{name}");
    }
}

/// 最後まで調べ終わった後でも、同じように続きから鳴る
#[test]
fn resumes_after_scan() {
    for (name, count) in [("alac.m4a", 1), ("vbr.mp3", 40), ("tone.aac", 10)] {
        let file = data(name).repeat(count);
        let pcm = play(&mut Music::open(Box::new(file.clone())).unwrap());
        let off = Rc::new(Cell::new(false));
        let mut music = Music::open(Box::new(Unplugged(file, off.clone()))).unwrap();
        while !music.scan() {}
        off.set(true);
        let at = pcm.len() - 4096;
        let mut chunk = vec![[0; 2]; 2048];
        assert!(!music.render(at, &mut chunk) && music.failed(), "{name}");
        off.set(false);
        assert!(music.seek(at) && music.scan() && !music.failed(), "{name}");
        assert!(music.render(at, &mut chunk) && chunk == pcm[at..at + 2048], "{name}");
    }
}

/// 1 byte のフレームが大量にあると書かれた断片化 MP4 でも、一覧は大きくなりすぎない
#[test]
fn limits_fragment_samples() {
    let mut file = data("fragments.m4a");
    let find = |file: &[u8], kind: &[u8]| file.windows(4).position(|x| x == kind).unwrap();
    file.truncate(find(&file, b"moof") - 4);
    let id_at = find(&file, b"trex") + 8;
    let id: [u8; 4] = file[id_at..id_at + 4].try_into().unwrap();
    let boxed = |kind: &[u8], body: Vec<u8>| [&(body.len() as u32 + 8).to_be_bytes(), kind, &body].concat();
    let words = |words: &[u32]| words.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>();
    let tfhd = boxed(b"tfhd", [&words(&[0x2_0010])[..], &id, &words(&[1])].concat());
    let trun = boxed(b"trun", words(&[1, u32::MAX, 0]));
    let traf = boxed(b"traf", [tfhd, trun.repeat(100)].concat());
    file.extend(boxed(b"moof", traf));
    file.extend(boxed(b"mdat", vec![0; 5 << 20]));
    let music = Music::open(Box::new(file)).unwrap();
    assert!(music.length() <= (mp4::MAX_SAMPLES as usize) * 1024 * 48 / 44);
}

/// 壊れたファイルでも止まらない
#[test]
fn survives_damage() {
    let mut random = 1u32;
    let mut next = |limit: usize| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize % limit
    };
    for name in FILES {
        for round in 0..if cfg!(debug_assertions) { 6 } else { 300 } {
            let mut file = data(name);
            for _ in 0..1 << (round % 10) {
                let at = next(file.len());
                file[at] = next(256) as u8;
            }
            file.truncate(file.len() - next(file.len() / 2));
            if let Ok(mut music) = Music::open(Box::new(file)) {
                if music.length() < 10 * RATE {
                    play(&mut music);
                }
                music.render(next(4 * RATE), &mut [[0; 2]; 100]);
            }
        }
    }
}
