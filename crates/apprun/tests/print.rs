//! 印刷アプリ（webapps/print）から、手元に立てたプリンターに印刷して、届いた中身を確かめる
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};

const WIDTH: usize = 2480; // A4 の 300 dpi
const HEIGHT: usize = 3508;
const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

struct Attribute(&'static str, u8, &'static [&'static [u8]]);

const PWG: &[Attribute] = &[
    Attribute("document-format-supported", 0x49, &[b"image/pwg-raster"]),
    Attribute("pwg-raster-document-resolution-supported", 0x32, &[&[0, 0, 0, 150, 0, 0, 0, 150, 3], &[0, 0, 1, 44, 0, 0, 1, 44, 3]]),
    Attribute("pwg-raster-document-sheet-back", 0x44, &[b"flipped"]),
    Attribute("pwg-raster-document-type-supported", 0x44, &[b"srgb_8", b"sgray_8"]),
];
const URF: &[Attribute] = &[
    Attribute("document-format-supported", 0x49, &[b"image/urf"]),
    Attribute("urf-supported", 0x44, &[b"V1.4", b"CP1", b"W8", b"SRGB24", b"RS300", b"DM1"]),
];
const PDF: &[Attribute] = &[
    Attribute("document-format-supported", 0x49, &[b"application/pdf"]),
    Attribute("page-ranges-supported", 0x22, &[&[1]]),
    Attribute("print-scaling-supported", 0x44, &[b"auto", b"none"]),
];
const COMMON: &[Attribute] = &[
    Attribute("printer-make-and-model", 0x41, &[b"Test Printer"]),
    Attribute("printer-state", 0x23, &[&[0, 0, 0, 3]]),
    Attribute("printer-state-reasons", 0x44, &[b"none"]),
    Attribute("color-supported", 0x22, &[&[1]]),
    Attribute("sides-supported", 0x44, &[b"one-sided", b"two-sided-long-edge", b"two-sided-short-edge"]),
    Attribute("media-supported", 0x44, &[b"na_letter_8.5x11in", b"iso_a4_210x297mm", b"custom_min_76.2x127mm"]),
    Attribute("media-default", 0x44, &[b"iso_a4_210x297mm"]),
    Attribute("job-id", 0x21, &[&[0, 0, 0, 7]]),
    Attribute("job-state", 0x23, &[&[0, 0, 0, 9]]),
];

struct Job {
    attributes: Vec<u8>,
    document: Vec<u8>,
}

impl Job {
    fn has(&self, name: &str, value: &[u8]) -> bool {
        let mut wanted = name.as_bytes().to_vec();
        wanted.extend((value.len() as u16).to_be_bytes());
        wanted.extend(value);
        self.attributes.windows(wanted.len()).any(|part| part == wanted)
    }
}

fn line(stream: &mut TcpStream) -> Option<String> {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).ok()?;
        line.push(byte[0]);
        if line[0] == 0x16 {
            return None; // TLS の始まり
        }
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).ok()
}

fn body(stream: &mut TcpStream) -> Option<Vec<u8>> {
    assert_eq!(line(stream)?, "POST /ipp/print HTTP/1.1");
    let mut length = None;
    loop {
        let header = line(stream)?.to_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("content-length: ") {
            length = value.parse().ok();
        }
    }
    let mut out = Vec::new();
    if let Some(length) = length {
        out.resize(length, 0);
        stream.read_exact(&mut out).ok()?;
        return Some(out);
    }
    loop {
        let size = usize::from_str_radix(&line(stream)?, 16).ok()?;
        let start = out.len();
        out.resize(start + size, 0);
        stream.read_exact(&mut out[start..]).ok()?;
        assert_eq!(line(stream)?, "");
        if size == 0 {
            return Some(out);
        }
    }
}

// 要求の設定の終わり（中身の始まり）を探す
fn document(request: &[u8]) -> usize {
    let mut at = 8;
    while request[at] != 3 {
        at += 1;
        if request[at - 1] < 0x10 {
            continue;
        }
        for _ in 0..2 {
            at += 2 + u16::from_be_bytes([request[at], request[at + 1]]) as usize;
        }
    }
    at + 1
}

// 暗号化した通信はできないプリンター
fn printer(able: &'static [Attribute]) -> (u16, Receiver<Job>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, jobs) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let Some(request) = body(&mut stream) else { continue };
            if request[3] == 2 {
                let at = document(&request);
                let _ = sender.send(Job { attributes: request[..at].to_vec(), document: request[at..].to_vec() });
            }
            let mut reply = vec![2, 0, 0, 0, 0, 0, 0, 1, 1];
            for Attribute(name, tag, values) in able.iter().chain(COMMON) {
                for (i, value) in values.iter().enumerate() {
                    let name = if i == 0 { name.as_bytes() } else { b"" };
                    reply.push(*tag);
                    reply.extend((name.len() as u16).to_be_bytes());
                    reply.extend(name);
                    reply.extend((value.len() as u16).to_be_bytes());
                    reply.extend(*value);
                }
            }
            reply.push(3);
            // 途中で分けて送っても読めること
            let _ = write!(stream, "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n");
            let _ = stream.write_all(&reply[..5]);
            let _ = write!(stream, "\r\n{:x}\r\n", reply.len() - 5);
            let _ = stream.write_all(&reply[5..]);
            let _ = stream.write_all(b"\r\n0\r\n\r\n");
        }
    });
    (port, jobs)
}

struct Page {
    width: usize,
    height: usize,
    depth: usize,
    data: Vec<u8>,
}

impl Page {
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let at = (y * self.width + x) * self.depth;
        if self.depth == 1 { [self.data[at]; 3] } else { self.data[at..at + 3].try_into().unwrap() }
    }

    fn is_white(&self) -> bool {
        self.data.iter().all(|&byte| byte == 255)
    }
}

// 縮めた行を戻す（PWG 5102.4 の 4.4）。読んだ長さも返す
fn unpack(data: &[u8], width: usize, height: usize, depth: usize) -> (Page, usize) {
    let mut out = Vec::with_capacity(width * height * depth);
    let mut at = 0;
    while out.len() < width * height * depth {
        let same = data[at] as usize + 1;
        at += 1;
        let start = out.len();
        while out.len() < start + width * depth {
            let code = data[at] as usize;
            at += 1;
            assert_ne!(code, 128);
            let (literal, count) = if code < 128 { (1, code + 1) } else { (257 - code, 1) };
            for _ in 0..count {
                out.extend(&data[at..at + literal * depth]);
            }
            at += literal * depth;
        }
        assert_eq!(out.len(), start + width * depth, "行の長さが合いません");
        for _ in 1..same {
            out.extend_from_within(start..start + width * depth);
        }
    }
    assert_eq!(out.len(), width * height * depth);
    (Page { width, height, depth, data: out }, at)
}

fn word(data: &[u8], at: usize) -> usize {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

fn pwg(mut data: &[u8]) -> Vec<(Page, Vec<u8>)> {
    data = data.strip_prefix(b"RaS2").unwrap();
    let mut pages = Vec::new();
    while !data.is_empty() {
        let (header, rest) = data.split_at(1796);
        assert!(header.starts_with(b"PwgRaster\0"));
        assert_eq!((word(header, 276), word(header, 280)), (300, 300));
        assert!(header[1732..].starts_with(b"iso_a4_210x297mm\0"));
        let (page, used) = unpack(rest, word(header, 372), word(header, 376), word(header, 388) / 8);
        pages.push((page, header.to_vec()));
        data = &rest[used..];
    }
    pages
}

// 左下の角が赤、右上の角が青のページ
fn pdf(sizes: &[(u32, u32)]) -> Vec<u8> {
    let kids: Vec<String> = (0..sizes.len()).map(|i| format!("{} 0 R", 4 + i * 2)).collect();
    let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string(), format!("<</Type/Pages/Kids[{}]/Count {}>>", kids.join(" "), sizes.len())];
    for (i, (w, h)) in sizes.iter().enumerate() {
        let draw = format!("1 0 0 rg 0 0 72 72 re f 0 0 1 rg {} {} 72 72 re f", w - 72, h - 72);
        objects.push(format!("<</Length {}>>stream\n{draw}\nendstream", draw.len()));
        objects.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]/Contents {} 0 R>>", 3 + i * 2));
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut places = String::new();
    for (i, object) in objects.iter().enumerate() {
        places += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let start = out.len();
    out += &format!("xref\n0 {0}\n0000000000 65535 f \n{places}trailer<</Size {0}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", objects.len() + 1);
    out.into_bytes()
}

// file を開き、プリンターを足して、steps をしてから印刷する
fn print(name: &str, able: &'static [Attribute], file: &str, data: &[u8], steps: &[&str]) -> Job {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("print").join(name);
    let _ = std::fs::remove_dir_all(&folder);
    let app = folder.join("print");
    std::fs::create_dir_all(app.join("strings")).unwrap();
    std::fs::create_dir_all(app.join("icons")).unwrap();
    std::fs::create_dir_all(app.join("test")).unwrap();
    for dir in ["", "strings", "icons"] {
        for entry in std::fs::read_dir(root.join("webapps/print").join(dir)).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_file() {
                std::fs::copy(entry.path(), app.join(dir).join(entry.file_name())).unwrap();
            }
        }
    }
    std::fs::write(app.join("test").join(file), data).unwrap();
    let (port, jobs) = printer(able);
    let mut all = vec!["wait 500".to_string(), "click #add".into(), "wait 200".into(), format!("text 127.0.0.1:{port}"), "key Enter".into(), "wait 3000".into()];
    all.extend(steps.iter().map(|step| step.to_string()));
    all.extend(["click #primary".into(), "wait 20000".into()]);
    let steps: Vec<String> = all.iter().map(|step| format!("\"{step}\"")).collect();
    let saved = format!(r#"[{{\"host\":\"127.0.0.1\",\"port\":{port},\"path\":\"/ipp/print\",\"tls\":false,\"certificate\":\"\",\"name\":\"Test Printer\"}}]"#);
    let test = format!(
        r##"{{"argument": "test/{file}", "steps": [{}], "expect": [{{"text": "#progress", "is": "Printed"}}, {{"text": "#state", "is": "Ready"}}, {{"file": "appdata/print/printers.json", "is": "{saved}"}}]}}"##,
        steps.join(",")
    );
    std::fs::write(app.join("test.json"), test).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_apprun")).arg(&app).args(["--test", "--out"]).arg(folder.join("out")).current_dir(root).output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    jobs.try_recv().unwrap()
}

#[test]
fn two_sided_copies_become_pages() {
    // 部数を頼めないプリンターには、2 部を続けて送る。奇数ページの後ろに白紙を入れて、次の部を表から始める
    let job = print("two-sided", PWG, "a.pdf", &pdf(&[(595, 842), (842, 595), (595, 842)]), &["click #sides", "key Down", "key Enter", "click #copies", "key Ctrl+a", "text 2"]);
    assert!(job.has("media", b"iso_a4_210x297mm") && job.has("sides", b"two-sided-long-edge") && job.has("document-format", b"image/pwg-raster"));
    assert!(!job.has("copies", &[0, 0, 0, 2]));
    let pages = pwg(&job.document);
    assert_eq!(pages.len(), 8);
    let (left, right, top, bottom) = (150, WIDTH - 150, 150, HEIGHT - 150);
    for (i, (page, header)) in pages.iter().enumerate() {
        assert_eq!((page.width, page.height, page.depth), (WIDTH, HEIGHT, 3));
        assert_eq!((word(header, 272), word(header, 368), word(header, 452)), (1, 0, 8));
        assert_eq!((word(header, 456) as i32, word(header, 460) as i32), (1, if i % 2 == 0 { 1 } else { -1 }));
        let corners = [page.at(left, top), page.at(right, top), page.at(left, bottom), page.at(right, bottom)];
        let expected = match i % 4 {
            0 | 2 => [WHITE, BLUE, RED, WHITE],
            // 横長のページは、右に回してから、裏なので上下を逆にする
            1 => [WHITE, BLUE, RED, WHITE],
            _ => [WHITE; 4],
        };
        assert_eq!(corners, expected, "{} 枚目", i + 1);
        assert_eq!(page.is_white(), i % 4 == 3);
    }
}

#[test]
fn text_becomes_gray_apple_raster() {
    let text = "Kingy 印刷\n".repeat(60);
    let job = print("text", URF, "a.txt", text.as_bytes(), &["click #color", "key Down", "key Enter", "click #some", "click #range", "text 2"]);
    let data = job.document.strip_prefix(b"UNIRAST\0").unwrap();
    assert_eq!(word(data, 0), 1);
    let header = &data[4..36];
    assert_eq!(header[..4], [8, 0, 1, 4]);
    assert_eq!((word(header, 12), word(header, 16), word(header, 20)), (WIDTH, HEIGHT, 300));
    let (page, used) = unpack(&data[36..], WIDTH, HEIGHT, 1);
    assert_eq!(36 + used, data.len());
    assert!(!page.is_white());
    // 2 ページ目は数行なので、下の半分は白い
    assert!(page.data[WIDTH * HEIGHT / 2..].iter().all(|&byte| byte == 255));
}

#[test]
fn pdf_is_sent_as_it_is() {
    let data = pdf(&[(595, 842), (595, 842), (595, 842), (595, 842)]);
    let job = print("pdf", PDF, "a.pdf", &data, &["click #some", "click #range", "text 4, 1-2"]);
    assert!(job.has("document-format", b"application/pdf") && job.has("page-ranges", &[0, 0, 0, 1, 0, 0, 0, 2]));
    assert_eq!(job.document, data);
}

#[test]
fn pages_that_fit_the_paper_are_not_scaled() {
    let scaled = |name, sizes: &[(u32, u32)], steps: &[&str]| !print(name, PDF, "a.pdf", &pdf(sizes), steps).has("print-scaling", b"none");
    assert!(!scaled("same", &[(595, 842), (420, 595)], &[]));
    assert!(scaled("larger", &[(595, 842), (842, 1191)], &[]));
    assert!(scaled("turned", &[(595, 842), (842, 595)], &[]));
    assert!(!scaled("chosen", &[(595, 842), (842, 1191)], &["click #some", "click #range", "text 1"]));
}
