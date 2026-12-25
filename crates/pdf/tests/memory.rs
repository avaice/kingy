//! 中身を細工した PDF でも、使うメモリが上限に収まることを確かめる
use pdf::{Document, Picture, Source};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;

const LIMIT: usize = 200 << 20; // アプリが使えるメモリ（256 MB）より、余裕を見て小さくする

thread_local! {
    static NOW: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

// 使っているメモリを、テスト（スレッド）ごとに数える
struct Counter;

fn count(more: usize, less: usize) {
    let _ = NOW.try_with(|now| {
        now.set((now.get() + more).saturating_sub(less));
        PEAK.with(|peak| peak.set(peak.get().max(now.get())));
    });
}

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size(), 0);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size(), 0);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(0, layout.size());
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTER: Counter = Counter;

fn load(_: &str) -> Option<&'static [u8]> {
    static MONO: &[u8] = include_bytes!("../../../tools/fonts/NotoSansMono.ttf");
    Some(MONO)
}

// ページの辞書に足すもの、ページの中身、5 番からのもの
fn build(page: &str, content: &[u8], rest: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_vec();
    out.extend(b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 1000 1000] >> endobj\n");
    out.extend(format!("3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R {page} >> endobj\n").bytes());
    let content = stream("", content);
    for (i, obj) in [content].iter().chain(rest).enumerate() {
        out.extend(format!("{} 0 obj ", i + 4).bytes());
        out.extend(obj);
        out.extend(b" endobj\n");
    }
    out.extend(b"trailer << /Root 1 0 R >>\n%%EOF");
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >> stream\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\nendstream");
    out
}

// 同じ byte の並びを、短く圧縮したもの
fn long(dict: &str, byte: u8, length: usize) -> Vec<u8> {
    stream(&format!("{dict} /Filter /RunLengthDecode"), &[129, byte].repeat(length / 128))
}

fn text(text: impl Into<String>) -> Vec<u8> {
    text.into().into_bytes()
}

// 描いたページと、使ったメモリのいちばん多かったとき
fn draw(data: Vec<u8>, scale: f32) -> (Picture, usize) {
    let start = NOW.get();
    PEAK.set(start);
    let mut doc = Document::open(Rc::new(Source::whole(data)), "", load).expect("open");
    let picture = doc.render(0, scale, None).expect("render");
    (picture, PEAK.get() - start)
}

#[track_caller]
fn fits(data: Vec<u8>, scale: f32) -> Picture {
    let (picture, peak) = draw(data, scale);
    println!("{} MB", peak >> 20);
    assert!(peak < LIMIT, "{} MB", peak >> 20);
    picture
}

fn dark(picture: &Picture, rows: std::ops::Range<usize>) -> usize {
    let row = picture.width as usize * 4;
    picture.rgba[rows.start * row..rows.end * row].chunks_exact(4).filter(|p| p[0] < 128).count()
}

const FONTS: usize = 200;

// 同じフォントのファイルを指す、別々のフォント
fn font() -> String {
    String::from(
        "<< /Type /Font /Subtype /TrueType /BaseFont /A /Encoding /WinAnsiEncoding \
        /FontDescriptor << /Type /FontDescriptor /Flags 32 /FontFile2 5 0 R >> >>",
    )
}

#[test]
fn many_fonts() {
    let names: String = (0..FONTS).map(|i| format!("/F{i} {} 0 R ", i + 6)).collect();
    let content: String = (0..FONTS).map(|i| format!("BT /F{i} 4 Tf 10 {} Td (Hello) Tj ET\n", 990 - i * 4)).collect();
    let mut rest = vec![stream("", load("").unwrap())];
    rest.extend((0..FONTS).map(|_| text(font())));
    let picture = fits(build(&format!("/Resources << /Font << {names} >> >>"), content.as_bytes(), &rest), 1.0);
    assert!(picture.missing);
    // 上限を超えた後の字も、代わりのフォントで描く
    let lines: Vec<usize> = (0..FONTS).map(|i| dark(&picture, 10 + i * 4 - 4..10 + i * 4)).collect();
    assert!(lines.iter().all(|&n| n > 0), "{lines:?}");
}

#[test]
fn fonts_kept_by_states() {
    let page = format!("/Resources << /Font << /F {} >> >>", font());
    fits(build(&page, "/F 9 Tf q ".repeat(FONTS).as_bytes(), &[stream("", load("").unwrap())]), 1.0);
}

#[test]
fn clips_kept_by_states() {
    let content = "q 0 0 m 1000 0 l 500 1000 l W n 0 0 9 9 re f ".repeat(120);
    fits(build("", content.as_bytes(), &[]), 1.4);
}

#[test]
fn soft_masks_kept_by_states() {
    let page = "/Resources << /ExtGState << /G << /SMask << /S /Alpha /G 5 0 R >> >> >> >>";
    let form = stream("/Subtype /Form /BBox [0 0 1000 1000]", b"0 0 500 500 re f");
    fits(build(page, "q /G gs 0 0 9 9 re f ".repeat(120).as_bytes(), &[form]), 1.4);
}

#[test]
fn nested_groups() {
    let page = "/Resources << /XObject << /F 5 0 R >> /ExtGState << /G << /ca 0.5 >> >> >>";
    let form =
        stream("/Subtype /Form /BBox [0 0 1000 1000] /Group << /S /Transparency >>", b"/G gs /F Do 0 0 500 500 re f");
    fits(build(page, b"/G gs /F Do", &[form]), 2.8);
}

#[test]
fn nested_contents() {
    let page = "/Resources << /XObject << /F 5 0 R >> >>";
    let mut data = Vec::new();
    data.extend(b"\x05/F Do ");
    data.extend([129, b' '].repeat((30 << 20) / 128));
    let form = stream("/Subtype /Form /BBox [0 0 1000 1000] /Filter /RunLengthDecode", &data);
    fits(build(page, b"/F Do", &[form]), 1.0);
}

#[test]
fn colors_kept_by_states() {
    let page = "/Resources << /ColorSpace << /C [/Indexed /DeviceRGB 255 5 0 R] >> >>";
    fits(build(page, "/C cs q ".repeat(100).as_bytes(), &[long("", 0, 4 << 20)]), 1.0);
    let page = "/Resources << /ColorSpace << /C [/Separation /A /DeviceGray 5 0 R] >> >>";
    let function = long("/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [1000000] /BitsPerSample 1", 0, 1 << 17);
    fits(build(page, "/C cs q ".repeat(80).as_bytes(), &[function]), 1.0);
}

#[test]
fn dashes_kept_by_states() {
    let content = format!("[{}] 0 d {}", "1 ".repeat(300_000), "q ".repeat(400));
    fits(build("", content.as_bytes(), &[]), 1.0);
}

#[test]
fn dashes_along_long_lines() {
    let content =
        "1 J 1 w [0 0.6] 0 d 0 500 m 30000 501 l 0 502 l 30000 503 l 0 504 l 30000 505 l 0 506 l 30000 507 l S";
    fits(build("", content.as_bytes(), &[]), 1.0);
}

#[test]
fn huge_strokes() {
    for width in [1, 9] {
        let content = format!("1 j {width} w 0 0 m {}S", "0 9 l 0 0 l ".repeat(300_000));
        fits(build("", content.as_bytes(), &[]), 1.0);
    }
}

#[test]
fn huge_paths() {
    let content = format!("0 0 m {}f", "9 9 l 0 0 l ".repeat(1_000_000));
    fits(build("", content.as_bytes(), &[]), 1.0);
}

#[test]
fn huge_text_clips() {
    let page = format!("/Resources << /Font << /F {} >> >>", font());
    let content = format!("BT /F 9 Tf 7 Tr ({}) Tj ET", "8".repeat(600_000));
    fits(build(&page, content.as_bytes(), &[stream("", load("").unwrap())]), 1.0);
}

#[test]
fn huge_arrays() {
    fits(build("", format!("[{}] 0 d", "0 ".repeat(12_000_000)).as_bytes(), &[]), 1.0);
    fits(build("", format!("[{}] ", "0 ".repeat(900_000)).repeat(20).as_bytes(), &[]), 1.0);
}

#[test]
fn many_large_objects() {
    // まとめたストリーム 100 個の中の、注釈 1 つずつ
    let numbers: String = (0..100).map(|i| format!("{} 0 R ", 1000 + i)).collect();
    let rest: Vec<Vec<u8>> = (0..100)
        .map(|i| {
            let head = format!("{} 0 << /Subtype /Link >> ", 1000 + i);
            let mut data = vec![head.len() as u8 - 1];
            data.extend(head.bytes());
            data.extend([129, b' '].repeat((4 << 20) / 128));
            stream(&format!("/Type /ObjStm /N 1 /First {} /Filter /RunLengthDecode", 7), &data)
        })
        .collect();
    fits(build(&format!("/Annots [{numbers}]"), b"", &rest), 1.0);
    // 大きな配列を持つ注釈
    let numbers: String = (0..60).map(|i| format!("{} 0 R ", 5 + i)).collect();
    let rest = vec![text(format!("<< /A [{}] >>", "0 ".repeat(200_000))); 60];
    fits(build(&format!("/Annots [{numbers}]"), b"", &rest), 1.0);
}

#[test]
fn huge_glyph_tables() {
    // 長さ 0 の名前が並ぶ post
    let mut font = b"\0\x01\0\0\0\x02\0\0\0\0\0\0".to_vec();
    for (name, at, length) in [(b"glyf", 44, 4), (b"post", 48, 20u32 << 20)] {
        font.extend(name);
        font.extend([0; 4]);
        font.extend(u32::to_be_bytes(at));
        font.extend(length.to_be_bytes());
    }
    font.extend([0; 4]);
    font.extend(b"\0\x02\0\0");
    font.resize(24 << 20, 0);
    let page = format!("/Resources << /Font << /F {} >> >>", self::font());
    fits(build(&page, b"/F 9 Tf", &[stream("", &font)]), 1.0);
    // 符号の多い ToUnicode
    let map: String = (0..1_000_000)
        .map(|i| format!("<{i:06x}><41>\n"))
        .collect::<Vec<_>>()
        .chunks(1000)
        .map(|part| format!("{} endbfchar\n", part.concat()))
        .collect();
    let page = "/Resources << /Font << /F << /Subtype /Type1 /BaseFont /A /ToUnicode 5 0 R >> >> >>";
    fits(build(page, b"/F 9 Tf", &[stream("", map.as_bytes())]), 1.0);
}

#[test]
fn huge_tables_of_objects() {
    let mut data = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_vec();
    data.extend(b"2 0 obj << /Kids [<< /MediaBox [0 0 9 9] >>] >> endobj\n");
    let at = data.len();
    data.extend(b"3 0 obj ");
    data.extend(long("/Type /XRef /Root 1 0 R /Size 8000000 /W [1 0 0]", 1, 8 << 20));
    data.extend(format!(" endobj\nstartxref\n{at}\n%%EOF").bytes());
    fits(data, 1.0);
}

// まとめたストリーム。中の値は number 番の 1 つで、残りは空白
fn packed(number: usize, value: &str, length: usize) -> Vec<u8> {
    let head = format!("{number} 0 {value} ");
    let first = format!("{number} 0 ").len();
    let mut data = vec![head.len() as u8 - 1];
    data.extend(head.bytes());
    data.extend([129, b' '].repeat(length / 128));
    stream(&format!("/Type /ObjStm /N 1 /First {first} /Filter /RunLengthDecode"), &data)
}

// 忘れたものを読み直し続けて、終わらなくなることがない
#[test]
fn ends_when_reading_again() {
    // 覚えきれない大きさの 2 つを、交互に指す
    let page = format!("/Annots [{}]", "1000 0 R 1001 0 R ".repeat(20_000));
    let rest = [packed(1000, "<< >>", 20 << 20), packed(1001, "<< >>", 20 << 20)];
    fits(build(&page, b"", &rest), 1.0);
    let page = format!("/Annots [{}]", "5 0 R 6 0 R ".repeat(20_000));
    let large = text(format!("[{}]", "0 ".repeat(400_000)));
    fits(build(&page, b"", &[large.clone(), large]), 1.0);
}

#[test]
fn ends_with_fonts_that_do_not_fit() {
    let map: String = (0..100).map(|i| format!("<{i:04x}><{}> endbfchar\n", "41".repeat(30_000))).collect();
    let names: String = (0..40).map(|i| format!("/F{i} {} 0 R ", i + 6)).collect();
    let font = text("<< /Subtype /Type1 /BaseFont /A /ToUnicode 5 0 R >>");
    let content: String = (0..2000).map(|i| format!("/F{} 9 Tf ", i % 40)).collect();
    let mut rest = vec![stream("", map.as_bytes())];
    rest.extend(vec![font; 40]);
    let page = format!("/Resources << /Font << {names} >> >>");
    assert!(fits(build(&page, content.as_bytes(), &rest), 1.0).missing);
}

#[test]
fn ends_with_masks_that_do_not_fit() {
    let page = format!("/Resources << /Font << /F {} >> >>", font());
    let clips = "q 0 0 m 1000 0 l 500 1000 l W n 0 0 9 9 re f ".repeat(120);
    let content = format!("{clips} BT /F 9 Tf ({}) Tj ET", "8".repeat(100_000));
    assert!(fits(build(&page, content.as_bytes(), &[stream("", load("").unwrap())]), 1.4).missing);
}

#[test]
fn ends_with_patterns_that_are_arrays() {
    let page = "/Resources << /Pattern << /P 5 0 R >> >>";
    let content = format!("/Pattern cs {}", "/P scn ".repeat(200_000));
    fits(build(page, content.as_bytes(), &[text(format!("[{}]", "0 ".repeat(400_000)))]), 1.0);
}
