//! ページを 1 つ、枠なしで開いて描く（実サイトの確認用。時刻は実際のもの）
//!   cargo run --profile fast --bin site -- <URL | ファイル> [手順...] [--size 1280x900] [--out build/site] [--block host,host]
//!   手順: "wait 3000" "shot 名前" "eval 式" "scroll y" "move x y" "click x y" "down x y" "drag x y" "up x y"
//!   "wheel x y n" "text abc" "key Ctrl+a [回数]"
use apprun::{host, script};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use ui::Point;
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::page::Page;
use webview::{api, net};

struct Site {
    page: Page,
    view: Viewport,
    size: (usize, usize),
    pixels: Vec<u32>,
    out: PathBuf,
}

impl Site {
    fn step(&mut self) {
        if self.page.waiting() {
            self.page.fetch(&self.view);
        }
        if let Some(requests) = self.page.frame.tick(&self.view) {
            self.page.requests(requests);
        }
        self.page.frame.dialogs(api::take_dialogs());
        self.page.follow();
        self.draw();
    }

    fn draw(&mut self) {
        let (w, h) = self.size;
        if self.page.frame.needs_draw() {
            self.page.frame.draw(&mut self.pixels, w, h, w);
        }
    }

    fn run(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.step();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn eval(&mut self, js: &str) -> String {
        let Some(live) = self.page.frame.live.as_mut() else { return "no page".into() };
        let vm = live.vm();
        match vm.eval_script(js, "eval") {
            Ok(v) => vm.to_rust_string(v).unwrap_or_else(|_| "?".into()),
            Err(e) => e,
        }
    }

    fn pointer(&mut self, kind: kingy::PointerKind, at: Point) {
        self.page.frame.pointer(kind, at, (false, false));
        self.run(30);
    }

    fn act(&mut self, step: &str) -> Result<(), String> {
        let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
        let point = || -> Result<Point, String> {
            let (x, y) = rest.split_once(' ').ok_or("<x> <y>")?;
            Ok(Point { x: x.parse().map_err(|_| "bad x")?, y: y.parse().map_err(|_| "bad y")? })
        };
        match verb {
            "wait" => self.run(rest.parse().map_err(|_| "wait <ms>")?),
            "eval" => println!("{}", self.eval(rest)),
            // 読んだ画像とフォント
            "loads" => {
                for load in &self.page.frame.screen.borrow().loads {
                    println!("{} {} {}x{} {} {}", load.kind, load.bytes, load.size.0, load.size.1, load.error, load.src);
                }
            }
            "scroll" => {
                self.page.frame.scroll_to(rest.parse().map_err(|_| "scroll <y>")?);
                self.run(1500);
            }
            "move" => {
                self.page.frame.pointer_move(Some(point()?), 0);
                self.run(30);
            }
            "click" => {
                let at = point()?;
                self.page.frame.pointer_move(Some(at), 0);
                self.pointer(kingy::PointerKind::Down(kingy::MouseButton::Left), at);
                self.pointer(kingy::PointerKind::Up(kingy::MouseButton::Left), at);
            }
            "down" | "up" | "drag" => {
                let at = point()?;
                match verb {
                    "down" => self.pointer(kingy::PointerKind::Down(kingy::MouseButton::Left), at),
                    "up" => self.pointer(kingy::PointerKind::Up(kingy::MouseButton::Left), at),
                    _ => self.page.frame.pointer_move(Some(at), 1),
                }
                self.run(30);
            }
            "wheel" => {
                let n: Vec<i32> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                let [x, y, n] = n[..] else { return Err("wheel <x> <y> <n>".into()) };
                self.pointer(kingy::PointerKind::Wheel(n as i8), Point { x, y });
            }
            "text" => {
                for c in rest.bytes() {
                    self.page.frame.key(kingy::keyboard::Key::Character(c), (c.is_ascii_uppercase(), false, false), false);
                    self.step();
                }
            }
            "key" => {
                use kingy::keyboard::Key;
                let (spec, count) = rest.split_once(' ').unwrap_or((rest, "1"));
                let count: usize = count.parse().map_err(|_| "key <name> [count]")?;
                let (ctrl, spec) = spec.strip_prefix("Ctrl+").map_or((false, spec), |spec| (true, spec));
                let (shift, name) = spec.strip_prefix("Shift+").map_or((false, spec), |spec| (true, spec));
                let key = match name {
                    "Enter" => Key::Enter,
                    "Escape" => Key::Escape,
                    "Tab" => Key::Tab,
                    "Backspace" => Key::Backspace,
                    "Delete" => Key::Delete,
                    "Up" => Key::Up,
                    "Down" => Key::Down,
                    "Left" => Key::Left,
                    "Right" => Key::Right,
                    "Home" => Key::Home,
                    "End" => Key::End,
                    "PageUp" => Key::PageUp,
                    "PageDown" => Key::PageDown,
                    _ if name.len() == 1 => Key::Character(name.as_bytes()[0]),
                    _ => return Err("unknown key".into()),
                };
                for _ in 0..count {
                    self.page.frame.key(key, (shift, ctrl, false), false);
                    self.run(10);
                }
            }
            "shot" => {
                let path = self.out.join(format!("{rest}.png"));
                std::fs::write(&path, canvas::encode_png(self.size.0, self.size.1, &self.pixels)).map_err(|e| e.to_string())?;
                println!("{}", path.display());
            }
            _ => return Err("unknown step".into()),
        }
        Ok(())
    }
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let (mut target, mut steps, mut size, mut out, mut block) = (None, Vec::new(), (1280, 900), root.join("build/site"), Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().expect("value");
        match arg.as_str() {
            "--size" => {
                let v = value();
                let (w, h) = v.split_once('x').expect("WxH");
                size = (w.parse().expect("W"), h.parse().expect("H"));
            }
            "--out" => out = PathBuf::from(value()),
            "--block" => block = value().split(',').map(String::from).collect(),
            _ if target.is_none() => target = Some(arg),
            _ => steps.push(arg),
        }
    }
    let target = target.expect("usage: site <url | file> [steps...]");
    let disk = out.join("disk");
    let _ = std::fs::remove_dir_all(&disk);
    std::fs::create_dir_all(disk.join("system/storage")).unwrap();
    let no_steps: Vec<script::Step> = Vec::new();
    host::start(host::Setup { root, out: out.clone(), disk: disk.clone(), usb: None, name: "site".into(), package: Vec::new(), size, scale: 100, lang: 1, steps: no_steps, timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, battery: false, connections: false, block, disk_size: 256 << 20 });

    let view = Viewport { screen: (size.0 as u64, size.1 as u64), outer: None };
    let mut page = Page::new(100);
    page.frame.use_host_scrollbar();
    page.frame.place([0, 0, size.0 as i32, size.1 as i32], 100, &view);
    // 手元のファイルは data: として開く（同じ origin の読み込みは試せない）
    let url = match std::fs::read_to_string(&target) {
        Ok(html) => net::Url::parse(&format!("data:text/html;charset=utf-8,{}", html.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>()), None).expect("data URL"),
        Err(_) => net::address(&target).expect("URL"),
    };
    page.navigate(Visiting::user(url), false);
    let mut site = Site { page, view, size, pixels: vec![0xffffff; size.0 * size.1], out };
    for step in &steps {
        if let Err(e) = site.act(step) {
            eprintln!("{step}: {e}");
            std::process::exit(2);
        }
    }
    site.run(1100); // console.txt は 1 秒ごとに書かれる
    print!("{}", std::fs::read_to_string(disk.join("console.txt")).unwrap_or_default());
}
