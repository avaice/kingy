use canvas::{Canvas, Face, Fonts, encode_png};

fn decode(png: &[u8]) -> image::Image {
    image::decode(png, None).expect("decodes")
}

#[test]
fn png_round_trip() {
    let mut canvas = Canvas::new(97, 41, Fonts::default());
    canvas.rect(0, 0, 97, 41, 1);
    canvas.rect(10, 5, 30, 20, 14);
    canvas.rect(50, 30, 200, 200, 4); // はみ出す
    for i in 0..40 {
        canvas.rect(i * 2, i, 1, 1, (i % 16) as u8);
    }
    let png = encode_png(canvas.width, canvas.height, canvas.pixels());
    let image = decode(&png);
    assert_eq!((image.width, image.height), (97, 41));
    for (got, want) in image.pixels.iter().zip(canvas.pixels()) {
        assert_eq!(got & 0x00FF_FFFF, *want);
    }
}

#[test]
fn png_is_small_for_flat_screens() {
    let mut canvas = Canvas::new(933, 700, Fonts::default());
    canvas.rect(0, 0, 933, 700, 0);
    canvas.rect(200, 300, 16, 16, 14);
    let png = encode_png(canvas.width, canvas.height, canvas.pixels());
    println!("{} bytes", png.len());
    assert!(png.len() < 20_000, "{}", png.len());
    assert_eq!(decode(&png).width, 933);
}

fn font(size: usize) -> Option<Face> {
    let data = std::fs::read(format!("../../build/font{size}.bin")).ok()?;
    Face::new(data, size)
}

#[test]
fn text_with_the_real_font() {
    let (Some(small), Some(big)) = (font(16), font(24)) else {
        eprintln!("build/font16.bin がないので飛ばす");
        return;
    };
    let mut canvas = Canvas::new(300, 80, Fonts { big: Some(big), small: Some(small) });
    let end = canvas.text(8, 8, "score 12", 15, false);
    let end_small = canvas.text(8, 40, "あい abc", 14, true);
    assert!(end > 8 && end_small > 8);
    assert_eq!(canvas.text_width("score 12", false), end - 8);
    // 文字が描かれている（黒以外の画素がある）
    assert!(canvas.pixels().iter().any(|&p| p == 0xFFFFFF));
    assert!(canvas.pixels().iter().any(|&p| p != 0));
    let png = encode_png(canvas.width, canvas.height, canvas.pixels());
    assert_eq!(decode(&png).height, 80);
}

#[test]
fn fit_counts_bytes_and_width() {
    let canvas = Canvas::new(10, 10, Fonts::default()); // フォントなしでも、幅は半角 12・全角 24
    assert_eq!(canvas.fit(b"abcd", 30, false), (2, 24));
    assert_eq!(canvas.fit("あい".as_bytes(), 24, false), (3, 24));
    assert_eq!(canvas.fit(b"abc", 1000, true), (3, 24));
}
