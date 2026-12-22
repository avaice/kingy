//! 小さな PDF を組み立てて、読めること・描けることを確かめる
use pdf::{Document, Error, Picture, Source, Target};
use std::rc::Rc;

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

fn open(data: Vec<u8>, password: &str) -> Result<Document, Error> {
    Document::open(Rc::new(Source::whole(data)), password, load)
}

fn draw(data: Vec<u8>) -> Picture {
    open(data, "").expect("open").render(0, 1.0, None).expect("render")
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
    let doc = open(build(page, "", &[]), "").unwrap();
    let links = doc.links(0);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].rect, [10.0, 30.0, 20.0, 20.0]);
    assert!(matches!(&links[0].target, Target::Url(url) if url == "https://example.com/"));
    assert!(matches!(links[1].target, Target::Page(0, top) if top == 50.0));
}

#[test]
fn refuses_what_it_cannot_open() {
    let open = |data: &[u8]| open(data.to_vec(), "").err();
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
    assert_eq!(open(data.into_bytes(), "").err(), Some(Error::Broken));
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
    let doc = open(build("", "", &[&page(70), &page(80)]), "").unwrap();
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
    let links = open(data.into_bytes(), "").unwrap().links(0);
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

// 32 × 32 画素の画像を、ページの左下に 1 画素 1 pt で描く
fn image(extra: &str, hex: &str) -> Picture {
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 32 /Height 32 {extra} /Length {} >> stream\n{hex}>\nendstream",
        hex.len() + 1
    );
    let picture = draw(build("/Resources << /XObject << /I 5 0 R >> >>", "32 0 0 32 0 0 cm /I Do", &[&image]));
    assert!(!picture.missing);
    picture
}

#[test]
fn reads_scans() {
    let fax = "3502ffff93505ffffffffffffffffff0010010";
    let jbig2 = "000000003000010000001300000020000000200000000000000000010000000000012600010000002d000000200000002000 \
        00000000000000000003fffdff02fefefeff212ba6312736103ff6de45e867fcff7fffac";
    let gray = "/BitsPerComponent 1 /ColorSpace /DeviceGray";
    let images = [
        (
            format!(
                "{gray} /Filter [/ASCIIHexDecode /CCITTFaxDecode] /DecodeParms [null << /K -1 /Columns 32 /BlackIs1 true >>]"
            ),
            fax,
        ),
        (format!("{gray} /Filter [/ASCIIHexDecode /JBIG2Decode]"), jbig2),
    ];
    // 左上の 16 × 8 と、右下の 16 × 24 が黒
    for (extra, hex) in images {
        let picture = image(&extra, hex);
        for (x, y) in (0..32).flat_map(|y| (0..32).map(move |x| (x, y))) {
            let value = if (x < 16) == (y < 8) { 0 } else { 255 };
            assert_eq!(at(&picture, x, 168 + y), [value; 3], "{extra} {x} {y}");
        }
    }
}

#[test]
fn reads_photos() {
    let jpx = "ff4fff51002f0000000000200000002000000000000000000000002000000020000000000000000000030701010701010701 \
        01ff52000c00000001010104040001ff5c00074040484850ff90000a0000000000cc0001ff93cfb448115054aff4c8609380 \
        00000000061212ff7fdf82203bb90f2bf9e6641d32a94f2761b0cc12f3fcd00e90ce03fca12d837447c7cfff74dc4df84ff1 \
        6fdd8f1fb1e3f63c7fac06f63c7ec78fd8f1fe6fabd8f1fb1e3f63c7ff7fff1a60369e413b64b90d336104d17da00309097f \
        bb2db601846b2598f55e7f999fe67f0fd6405a1f9a9f47cfff74dc4df84fe5acdd8f1fb1e3f63c7f9d1d763c7ec78fd8f1fe \
        d749d8f1fb1e3f63bf80c7da0a0035f23faabdcfc018369e41e38d9fffd9";
    let baseline = "ffd8ffe000104a46494600010100000100010000ffdb0043000302020302020303030304030304050805050404050a070706 \
        080c0a0c0c0b0a0b0b0d0e12100d0e110e0b0b1016101113141515150c0f171816141812141514ffdb004301030404050405 \
        09050509140d0b0d141414141414141414141414141414141414141414141414141414141414141414141414141414141414 \
        1414141414141414ffc00011080020002003012200021101031101ffc4001600010101000000000000000000000000000007 \
        08ffc40014100100000000000000000000000000000000ffc4001501010100000000000000000000000000000907ffc40014 \
        110100000000000000000000000000000000ffda000c03010002110311003f00ce8021854d0200e30745f4007262d0200e30 \
        747fffd9";
    let progressive = "ffd8ffe000104a46494600010100000100010000ffdb0043000302020302020303030304030304050805050404050a070706 \
        080c0a0c0c0b0a0b0b0d0e12100d0e110e0b0b1016101113141515150c0f171816141812141514ffdb004301030404050405 \
        09050509140d0b0d141414141414141414141414141414141414141414141414141414141414141414141414141414141414 \
        1414141414141414ffc20011080020002003012200021101031101ffc4001600010101000000000000000000000000000006 \
        07ffc4001501010100000000000000000000000000000806ffda000c03010002100310000001ce442aa60438c757c038c581 \
        0e31d7ffc40014100100000000000000000000000000000040ffda000801010001050207ffc4001411010000000000000000 \
        0000000000000020ffda0008010301013f011fffc40014110100000000000000000000000000000020ffda0008010201013f \
        011fffc40014100100000000000000000000000000000040ffda0008010100063f0207ffc400141001000000000000000000 \
        00000000000040ffda0008010100013f2107ffda000c03010002000300000010fc2fc2ffc400141101000000000000000000 \
        00000000000020ffda0008010301013f101fffc40014110100000000000000000000000000000020ffda0008010201013f10 \
        1fffc40014100100000000000000000000000000000040ffda0008010100013f1007ffd9";
    for (filter, hex) in [("JPXDecode", jpx), ("DCTDecode", baseline), ("DCTDecode", progressive)] {
        let extra = format!("/BitsPerComponent 8 /ColorSpace /DeviceRGB /Filter [/ASCIIHexDecode /{filter}]");
        let picture = image(&extra, hex);
        // 左が赤、右が青
        for (x, y) in (0..32).flat_map(|y| (0..32).map(move |x| (x, y))).filter(|(x, _)| !(14..18).contains(x)) {
            let [r, g, b] = at(&picture, x, 168 + y);
            let (on, off) = if x < 16 { (r, b) } else { (b, r) };
            assert!(on > 250 && off < 5 && g < 5, "{filter} {x} {y}: {r} {g} {b}");
        }
    }
}

#[test]
fn draws_a_part_of_the_page() {
    let mut doc = open(build("", "1 0 0 rg 7 11 m 90 60 l 20 190 l f", &[]), "").unwrap();
    let whole = doc.render(0, 3.0, None).unwrap();
    let part = doc.render(0, 3.0, Some([40, 200, 100, 150])).unwrap();
    assert_eq!((part.width, part.height), (100, 150));
    for (x, y) in (0..150).flat_map(|y| (0..100).map(move |x| (x, y))) {
        // 縁のなめらかさは、わずかに違う
        let near = at(&part, x, y).iter().zip(at(&whole, x + 40, y + 200)).all(|(a, b)| a.abs_diff(b) <= 24);
        assert!(near, "{x} {y}");
    }
}

#[test]
fn reads_only_what_it_needs() {
    // 途中に、読まなくてよい大きなものがある
    let filler = format!("<< /Length 4000000 >> stream\n{}\nendstream", "x".repeat(4_000_000));
    let mut data = build("", "1 0 0 rg 0 0 10 20 re f", &[&filler]);
    let place = |n: usize| data.windows(8).position(|w| w == format!("\n{n} 0 obj").as_bytes()).unwrap() + 1;
    let places: Vec<usize> = (1..=5).map(place).collect();
    let table: String = places.iter().map(|at| format!("{at:010} 00000 n \n")).collect();
    let start = data.len();
    data.extend(
        format!(
            "\nxref\n0 6\n0000000000 65535 f \n{table}trailer << /Root 1 0 R /Size 6 >>\nstartxref\n{}\n%%EOF",
            start + 1
        )
        .bytes(),
    );
    let count = Rc::new(std::cell::Cell::new(0));
    let (size, seen) = (data.len(), count.clone());
    let source = Source::parts(
        size,
        Box::new(move |at, out| {
            let n = out.len().min(data.len().saturating_sub(at));
            out[..n].copy_from_slice(&data[at..at + n]);
            seen.set(seen.get() + n);
            Some(n)
        }),
    );
    let picture = Document::open(Rc::new(source), "", load).unwrap().render(0, 1.0, None).unwrap();
    assert_eq!(at(&picture, 5, 185), [255, 0, 0]);
    assert!(count.get() < 200_000, "{}", count.get());
}

#[test]
fn opens_with_either_password() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../webapps/webtraveler/test/locked.pdf");
    let data = std::fs::read(path).unwrap();
    for wrong in ["", "Secret", "secret "] {
        assert_eq!(open(data.clone(), wrong).err(), Some(Error::Password));
    }
    for right in ["secret", "owner"] {
        let picture = open(data.clone(), right).unwrap().render(0, 1.0, None).unwrap();
        assert!(dark(&picture) > 200);
    }
}

#[test]
fn reads_again_after_a_failure() {
    // 中身はブロックとして覚えられない長さ
    let data = build("", &format!("1 0 0 rg 0 0 10 20 re f{}", " ".repeat(40_000)), &[]);
    let broken = Rc::new(std::cell::Cell::new(false));
    let (size, now) = (data.len(), broken.clone());
    let source = Rc::new(Source::parts(
        size,
        Box::new(move |at, out| {
            let n = out.len().min(data.len() - at);
            out[..n].copy_from_slice(&data[at..at + n]);
            (!now.get()).then_some(n)
        }),
    ));
    broken.set(true);
    assert_eq!(Document::open(source.clone(), "", load).err(), Some(Error::Unreadable));
    broken.set(false);
    let mut doc = Document::open(source.clone(), "", load).unwrap();
    broken.set(true);
    assert!(doc.render(0, 1.0, None).is_none() && source.failed());
    broken.set(false);
    assert_eq!(at(&doc.render(0, 1.0, None).unwrap(), 5, 185), [255, 0, 0]);
}
