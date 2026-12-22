//! PDF のページを画像（PPM）にする
//!   cargo run --release --example render -- <ファイル> <出力の前半> [1 pt の画素数] [ページ...]
//! 環境変数 PASSWORD にパスワード、AREA に描く範囲（左,上,幅,高さ）を書ける
use std::os::unix::fs::FileExt;
use std::rc::Rc;
use std::time::Instant;

fn load(name: &str) -> Option<&'static [u8]> {
    let file = if name.contains("mono") { "NotoSansMono.ttf" } else { "NotoSansJP.ttf" };
    let path = format!("{}/../../tools/fonts/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).ok().map(|data| &*data.leak())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = std::fs::File::open(&args[0]).expect("open");
    let size = file.metadata().expect("size").len() as usize;
    let read = move |at: usize, out: &mut [u8]| file.read_at(out, at as u64).ok();
    let password = std::env::var("PASSWORD").unwrap_or_default();
    let area = std::env::var("AREA").ok().map(|area| {
        let numbers: Vec<u32> = area.split(',').map(|v| v.parse().expect("area")).collect();
        numbers.try_into().expect("area")
    });
    let mut doc = match pdf::Document::open(Rc::new(pdf::Source::parts(size, Box::new(read))), &password, load) {
        Ok(doc) => doc,
        Err(e) => {
            println!("{}: {e:?}", args[0]);
            std::process::exit(1);
        }
    };
    let scale = args.get(2).map_or(1.0, |s| s.parse().expect("scale"));
    let mut pages: Vec<usize> = args.iter().skip(3).map(|p| p.parse::<usize>().expect("page") - 1).collect();
    if pages.is_empty() {
        pages = (0..doc.pages()).collect();
    }
    for page in pages {
        let start = Instant::now();
        let picture = doc.render(page, scale, area).expect("render");
        let missing = if picture.missing { " missing" } else { "" };
        println!("{} {}: {}x{} {:?}{missing}", args[0], page + 1, picture.width, picture.height, start.elapsed());
        let mut out = format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
        out.extend(picture.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        std::fs::write(format!("{}-{}.ppm", args[1], page + 1), out).expect("write");
    }
}
