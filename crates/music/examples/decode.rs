//! ファイルを 48kHz・16bit・ステレオの PCM にする: cargo run --release --example decode 入力 [出力]
//! --native なら MP3 を元の周波数のまま、フレームごとに復号する（ほかのデコーダーとの比較用）
use music::{Music, mp3};
use std::time::Instant;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).filter(|arg| arg != "--native").collect();
    let file = std::fs::read(&args[0]).unwrap();
    let start = Instant::now();
    let mut pcm = Vec::new();
    if std::env::args().any(|arg| arg == "--native") {
        let mut decoder = mp3::Decoder::new();
        let mut at = 0;
        while let Some(header) = file.get(at..).and_then(|data| mp3::Header::parse(data, 0)) {
            let end = (at + header.size).min(file.len());
            decoder.decode(&header, &file[at..end], &mut pcm);
            at = end;
        }
    } else {
        let mut music = Music::open(Box::new(file)).expect("対応していないファイル");
        println!("{} {:.3} 秒（見積もり）", music.kind(), music.length() as f64 / music::RATE as f64);
        while pcm.len() < music.length() {
            let mut chunk = vec![[0; 2]; 2048.min(music.length() - pcm.len())];
            music.render(pcm.len(), &mut chunk);
            pcm.extend(chunk);
        }
    }
    println!("{} サンプル、{:.1} ミリ秒", pcm.len(), start.elapsed().as_secs_f64() * 1000.0);
    if let Some(out) = args.get(1) {
        std::fs::write(out, pcm.as_flattened().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    }
}
