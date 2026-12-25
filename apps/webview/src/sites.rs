// サイトごとに変えた権限（WebTraveler の「サイトの設定」が書く）。
//   1 行に 1 サイト。「https://example.com」の形の出どころ（file: は、まとめて「file://」）に、変えた権限を「名前=値」でタブ区切りに続ける。
//   知らない名前と値は読み飛ばす
use crate::live::now_ms;
use alloc::string::String;
use web::media::Autoplay;
use web::security::Storage;
use web::url::Url;

const PATH: &str = "system/config/sites.txt";
const MAX: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Site {
    pub clipboard: bool, // 操作の直後に、クリップボードに書いてよい
    pub popups: bool,    // 操作の後に、新しいウィンドウを開いてよい
    pub autoplay: Autoplay, // 音の出る再生
    pub storage: Storage,   // cookie と localStorage
}

impl Default for Site {
    fn default() -> Site {
        Site { clipboard: true, popups: true, autoplay: Autoplay::AfterActivation, storage: Storage::Allowed }
    }
}

// 設定の上での、url のサイトの名前。設定を変えられないもの（data: など）は None
pub fn name(url: &str) -> Option<String> {
    let url = Url::parse(url, None)?;
    match url.scheme.as_str() {
        "http" | "https" => Some(url.origin()),
        "file" => Some(String::from("file://")),
        _ => None,
    }
}

// name のサイトの設定。何行もあれば、どれかで断っているものを断る
pub fn parse(text: &str, name: &str) -> Site {
    let mut site = Site::default();
    for line in text.lines() {
        let mut fields = line.trim_end().split('\t');
        if fields.next() != Some(name) {
            continue;
        }
        for field in fields {
            match field {
                "clipboard=block" => site.clipboard = false,
                "popups=block" => site.popups = false,
                "storage=block" => site.storage = Storage::Blocked,
                "storage=first-party" if site.storage != Storage::Blocked => site.storage = Storage::FirstParty,
                "autoplay=block" => site.autoplay = Autoplay::Blocked,
                "autoplay=allow" if site.autoplay != Autoplay::Blocked => site.autoplay = Autoplay::Allowed,
                _ => {}
            }
        }
    }
    site
}

// url の文書を一番外に出すときの設定
pub fn of(url: &str) -> Site {
    Rules::new(url).get()
}

fn read() -> Option<String> {
    let size = kingy::read_file(PATH, &mut []).filter(|&size| size <= MAX)?;
    let mut data = alloc::vec![0; size];
    let len = kingy::read_file(PATH, &mut data)?.min(size);
    Some(String::from_utf8_lossy(&data[..len]).into_owned())
}

const FRESH: f64 = 1000.0; // 読んだものを使い続ける時間（ms）

// 1 つの文書に効く設定。kingy::revision は書き終わる前に変わるので、変わったあとに読んだものも、ずっとは使わない
#[derive(Default)]
pub struct Rules {
    name: Option<String>,
    read: Option<(u64, f64, Site)>, // 読んだときの kingy::revision と時刻
}

impl Rules {
    // url: 一番外の文書の URL
    pub fn new(url: &str) -> Rules {
        Rules { name: name(url), read: None }
    }

    pub fn get(&mut self) -> Site {
        let Some(name) = &self.name else { return Site::default() };
        let (revision, now) = (kingy::revision(), now_ms());
        match self.read {
            Some((seen, at, site)) if seen == revision && now - at < FRESH => site,
            _ => {
                let text = crate::api::allowed(kingy::Permission::Read).then(read).flatten();
                let site = parse(&text.unwrap_or_default(), name);
                self.read = Some((revision, now, site));
                site
            }
        }
    }
}
