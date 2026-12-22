//! 小さな PDF を組み立てて、読めること・描けることを確かめる
use pdf::{Document, Error, Picture, Target};

fn load(name: &str) -> Option<&'static [u8]> {
    let file = if name.contains("mono") { "NotoSansMono.ttf" } else { "NotoSansJP.ttf" };
    let path = format!("{}/../../tools/fonts/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).ok().map(|data| &*data.leak())
}

// 目次（xref）のない PDF。読むときに作り直される
fn build(page: &str, content: &str, rest: &[&str]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    out += "2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 200] >> endobj\n";
    out += &format!("3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R {page} >> endobj\n");
    out += &format!("4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n", content.len());
    for (i, obj) in rest.iter().enumerate() {
        out += &format!("{} 0 obj {obj} endobj\n", i + 5);
    }
    (out + "trailer << /Root 1 0 R >>\n%%EOF").into_bytes()
}

fn draw(data: Vec<u8>) -> Picture {
    Document::open(data, load).expect("open").render(0, 1.0).expect("render")
}

fn at(picture: &Picture, x: u32, y: u32) -> [u8; 3] {
    let i = (y * picture.width + x) as usize * 4;
    picture.rgba[i..i + 3].try_into().unwrap()
}

fn dark(picture: &Picture) -> usize {
    picture.rgba.chunks_exact(4).filter(|p| p[0] < 128).count()
}

#[test]
fn draws_from_the_bottom_left() {
    let picture = draw(build("", "1 0 0 rg 0 0 10 20 re f", &[]));
    assert_eq!((picture.width, picture.height, picture.missing), (100, 200, false));
    assert_eq!(at(&picture, 5, 185), [255, 0, 0]);
    assert_eq!(at(&picture, 5, 175), [255, 255, 255]);
    assert_eq!(at(&picture, 15, 185), [255, 255, 255]);
}

#[test]
fn turns_and_crops_the_page() {
    let picture = draw(build("/Rotate 90 /CropBox [0 0 50 200]", "1 0 0 rg 0 0 10 20 re f", &[]));
    assert_eq!((picture.width, picture.height), (200, 50));
    assert_eq!(at(&picture, 15, 5), [255, 0, 0]);
    assert_eq!(at(&picture, 25, 5), [255, 255, 255]);
}

#[test]
fn draws_japanese_without_an_embedded_font() {
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light /Encoding /90ms-RKSJ-H /DescendantFonts [<< \
        /Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light /CIDSystemInfo << /Ordering (Japan1) >> >>] >>";
    // Shift_JIS の「日本」
    let picture =
        draw(build("/Resources << /Font << /F 5 0 R >> >>", "BT /F 40 Tf 10 100 Td <93FA967B> Tj ET", &[font]));
    assert!(dark(&picture) > 200, "{}", dark(&picture));
}

#[test]
fn reports_images_it_cannot_read() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray \
        /Filter /JPXDecode /Length 1 >> stream\nx\nendstream";
    let picture = draw(build("/Resources << /XObject << /I 5 0 R >> >>", "50 0 0 50 0 0 cm /I Do", &[image]));
    assert!(picture.missing);
}

#[test]
fn finds_links() {
    let page = "/Annots [<< /Subtype /Link /Rect [10 150 30 170] /A << /S /URI /URI (https://example.com/) >> >> \
        << /Subtype /Link /Rect [0 0 10 10] /Dest [3 0 R /XYZ 0 150 0] >> \
        << /Subtype /Link /Rect [0 0 10 10] /A << /S /URI /URI (file:///secret) >> >>]";
    let doc = Document::open(build(page, "", &[]), load).unwrap();
    let links = doc.links(0);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].rect, [10.0, 30.0, 20.0, 20.0]);
    assert!(matches!(&links[0].target, Target::Url(url) if url == "https://example.com/"));
    assert!(matches!(links[1].target, Target::Page(0, top) if top == 50.0));
}

#[test]
fn refuses_what_it_cannot_open() {
    let open = |data: &[u8]| Document::open(data.to_vec(), load).err();
    assert_eq!(open(b"hello"), Some(Error::NotPdf));
    assert_eq!(open(b"%PDF-1.7\n%%EOF"), Some(Error::Broken));
    let mut locked = build("", "", &["<< /Filter /Standard /V 2 /R 3 /Length 128 /P -4 /O (x) /U (y) >>"]);
    let end = locked.windows(7).rposition(|w| w == b"trailer").unwrap();
    locked.truncate(end);
    locked.extend_from_slice(b"trailer << /Root 1 0 R /Encrypt 5 0 R /ID [(a) (a)] >>\n%%EOF");
    assert_eq!(open(&locked), Some(Error::Password));
}

#[test]
fn survives_endless_nesting() {
    let form = "<< /Type /XObject /Subtype /Form /BBox [0 0 100 200] /Resources << /XObject << /F 5 0 R >> >> \
        /Length 11 >> stream\n/F Do /F Do\nendstream";
    draw(build("/Resources << /XObject << /F 5 0 R >> >>", "/F Do", &[form]));
}

#[test]
fn skips_images_without_colors() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /Pattern \
        /Length 1 >> stream\nx\nendstream";
    let picture = draw(build("/Resources << /XObject << /I 5 0 R >> >>", "50 0 0 50 0 0 cm /I Do", &[image]));
    assert!(picture.missing);
}

#[test]
fn reads_reversed_lab_ranges() {
    let page =
        "/Resources << /ColorSpace << /C [/Lab << /WhitePoint [0.95 1 1.09] /Range [100 -100 100 -100] >>] >> >>";
    let picture = draw(build(page, "/C cs 100 0 0 sc 0 0 100 200 re f 0 0 0 sc 0 0 10 10 re f", &[]));
    assert_eq!(at(&picture, 5, 195), [0, 0, 0]);
    assert!(at(&picture, 50, 50).iter().all(|&v| v > 250));
}

#[test]
fn stops_at_endless_page_trees() {
    let data = String::from_utf8(build("", "", &["[<< /Kids 5 0 R >> << /Kids 5 0 R >>]"])).unwrap();
    let data = data.replace("/Kids [3 0 R]", "/Kids 5 0 R");
    assert_eq!(Document::open(data.into_bytes(), load).err(), Some(Error::Broken));
}

#[test]
fn stops_at_huge_functions() {
    // 8 段で 16 の 8 乗個になる関数の並び
    let mut rest: Vec<String> = (6..13).map(|n| format!("[{}]", format!("{n} 0 R ").repeat(16))).collect();
    rest.push("<< /FunctionType 2 /Domain [0 1] /N 1 >>".into());
    let rest: Vec<&str> = rest.iter().map(|v| &**v).collect();
    let page = "/Resources << /ColorSpace << /C [/Separation /Spot /DeviceRGB 5 0 R] >> >>";
    draw(build(page, "/C cs 1 sc 0 0 10 10 re f", &rest));
}

#[test]
fn prefers_the_last_object_when_rebuilding() {
    let packed = |content: &str| {
        let pair = format!("3 0 {content}");
        format!("<< /Type /ObjStm /N 1 /First 4 /Length {} >> stream\n{pair}\nendstream", pair.len())
    };
    let page = |width: u32| packed(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} 50] >>"));
    // 3 0 obj（ページ）を、後ろの 2 つのまとまりが順に書き換える
    let doc = Document::open(build("", "", &[&page(70), &page(80)]), load).unwrap();
    assert_eq!(doc.size(0), (80.0, 50.0));
}

#[test]
fn finds_named_destinations() {
    let page = "/Annots [<< /Subtype /Link /Rect [0 0 10 10] /Dest (b) >> << /Subtype /Link /Rect [0 0 10 10] \
        /Dest (none) >>]";
    let names =
        "<< /Kids [<< /Names [(a) [3 0 R /XYZ 0 180 0]] >> << /Names [(b) << /D [3 0 R /XYZ 0 150 0] >>] >>] >>";
    let data = String::from_utf8(build(page, "", &[names])).unwrap();
    let data = data.replace("/Catalog", "/Catalog /Names << /Dests 5 0 R >>");
    let links = Document::open(data.into_bytes(), load).unwrap().links(0);
    assert!(matches!(links[..], [ref link] if matches!(link.target, Target::Page(0, top) if top == 50.0)));
}

#[test]
fn draws_groups_and_patterns_inside_the_clip() {
    let form = "<< /Type /XObject /Subtype /Form /BBox [20 20 60 60] /Group << /S /Transparency >> /Length 48 >> \
        stream\n1 0 0 rg 0 0 100 100 re f 0 0 1 rg 40 40 9 9 re f\nendstream";
    let pattern = "<< /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Length 11 >> \
        stream\n0 0 5 10 re f\nendstream";
    let page = "/Resources << /XObject << /F 5 0 R >> /Pattern << /P 6 0 R >> /ExtGState << /G << /ca 0.5 >> >> \
        /ColorSpace << /C [/Pattern /DeviceRGB] >> >>";
    let content = "q /G gs /F Do Q /C cs 0 1 0 /P scn 0 100 20 20 re f 0 0 1 /P scn 20 100 20 20 re f";
    let picture = draw(build(page, content, &[form, pattern]));
    assert_eq!(at(&picture, 10, 190), [255, 255, 255]);
    let [r, g, b] = at(&picture, 25, 175);
    assert!(r == 255 && (126..=129).contains(&g) && g == b, "{r} {g} {b}");
    let [r, g, b] = at(&picture, 44, 155);
    assert!(b == 255 && (126..=129).contains(&g) && g == r, "{r} {g} {b}");
    // 同じパターンを 2 色で塗る
    assert_eq!([at(&picture, 2, 90), at(&picture, 7, 90)], [[0, 255, 0], [255, 255, 255]]);
    assert_eq!([at(&picture, 22, 90), at(&picture, 27, 90)], [[0, 0, 255], [255, 255, 255]]);
}
