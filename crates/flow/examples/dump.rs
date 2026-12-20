//! HTML のファイルを layout して、等幅の文字として出す。
//! cargo run --release --example dump -- page.html [幅] [--stat] [--links]
use std::time::Instant;

fn cols(c: char) -> u32 {
    if (c as u32) < 0x100 || ('\u{FF61}'..='\u{FF9F}').contains(&c) { 1 } else { 2 }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = None;
    let mut width = 1024;
    let (mut stat, mut links) = (false, false);
    for arg in &args {
        match arg.as_str() {
            "--stat" => stat = true,
            "--links" => links = true,
            a => match a.parse() {
                Ok(n) => width = n,
                Err(_) => path = Some(a),
            },
        }
    }
    let Some(path) = path else {
        eprintln!("dump page.html [幅] [--stat] [--links]");
        return;
    };
    let bytes = std::fs::read(path).expect("read");
    let t = Instant::now();
    let doc = engine::parse(&bytes);
    let parse = t.elapsed();
    let t = Instant::now();
    let page = flow::layout(&doc, width);
    let layout = t.elapsed();
    eprintln!(
        "{path}: {} bytes, {} nodes{}, parse {parse:?}, layout {layout:?}, {} lines, {} runs, text {} bytes, {} links, height {}",
        bytes.len(),
        doc.len(),
        if doc.is_truncated() { " (打ち切り)" } else { "" },
        page.lines.len(),
        page.runs.len(),
        page.text.len(),
        page.links.len(),
        page.height
    );
    if stat {
        return;
    }
    println!("title: {}", page.title);
    let mut out = String::new();
    let mut y = 0;
    for line in &page.lines {
        // 行の間の空きは、空の行で表す
        let mut gap = line.y.saturating_sub(y);
        while gap >= 8 {
            out.push('\n');
            gap = gap.saturating_sub(20);
        }
        y = line.y + line.height;
        if line.rule {
            out.push_str(&"-".repeat(width as usize / 8));
        }
        let mut col = 0;
        for run in page.runs_of(line) {
            let unit = if run.big { 12 } else { 8 };
            let x = run.x / 8;
            while col < x {
                out.push(' ');
                col += 1;
            }
            let text = page.run_text(run);
            if links && run.link != 0 {
                out.push('{');
            }
            if run.big {
                out.push('#');
            }
            out.push_str(text);
            if links && run.link != 0 {
                out.push('}');
            }
            col += text.chars().map(cols).sum::<u32>() * unit / 8;
            let end = run.x + text.chars().map(cols).sum::<u32>() * unit;
            if end > width {
                out.push_str(" <<はみ出し>>");
            }
        }
        out.push('\n');
    }
    print!("{out}");
}
