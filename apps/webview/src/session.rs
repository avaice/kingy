// 1 つのウィンドウの sessionStorage。ウィンドウを閉じるまでメモリに持ち、ファイルには残さない。
// 一番上の文書のサイトごとに分け、その中を、使う文書のサイトごとに分ける。
// 上限は、ほかのサイトが書いた量や書いたかどうかを知られないように、サイトごとに決めた大きさと、開いた数で決める
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use fetch::Url;

use crate::{files, guard};

pub const TOPS_MAX: usize = 50; // 一番上の文書のサイトの数
pub const FRAMES_MAX: usize = 24; // 一番上の文書のサイトが開く、iframe のサイトの数
pub const INNER_MAX: usize = 2; // その iframe のサイト 1 つが、中で開くサイトの数
pub const ORIGINS_MAX: usize = 100; // 1 つのサイトの、出どころの数

pub const HOST_MAX: usize = 254; // DNS の上限（末尾の . を含む）

// 1 つのサイトの大きさ（使うメモリ。byte）。離れると小さくする
pub const TOP_SIZE: usize = 16 << 20;
pub const FRAME_SIZE: usize = 256 << 10;
pub const LEFT_TOP_SIZE: usize = 256 << 10;
pub const LEFT_FRAME_SIZE: usize = 4 << 10;

pub type Items = Vec<(String, String)>;

struct Area {
    origin: String,
    size: usize,
    items: Items,
}

// 使う文書の 1 つのサイト。areas は書いた順
struct Site {
    name: String,
    areas: Vec<Area>,
    opened: Vec<String>, // iframe で開いたサイト
}

// 一番上の文書の 1 つのサイト
struct Top {
    name: String,
    sites: Vec<Site>, // 先頭は、一番上の文書と同じサイト
}

// 開いた順
#[derive(Default)]
pub struct Sessions {
    tops: Vec<Top>,
    staying: Vec<String>, // 今開いているもの。別のサイトのページを読み込んでいる間は、出しているものと 2 つ
}

// 出どころのサイト。出どころを持たない文書のものか、つなげない長さのホスト名なら None
pub fn site(origin: &str) -> Option<String> {
    let url = Url::parse(origin, None).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    let host = url.host().unwrap_or("");
    (host.len() <= HOST_MAX).then(|| format!("{}://{}", url.scheme(), guard::site(host)))
}

// site の返す名前の、:// より後ろ
pub fn host(site: &str) -> &str {
    site.split_once("://").map_or("", |(_, host)| host)
}

// 使うメモリ。String の分と、確保のたびに要る分も数える
pub fn size(items: &[(String, String)]) -> usize {
    items.iter().map(|(key, value)| key.len() + value.len() + size_of::<(String, String)>() + 32).sum()
}

impl Site {
    fn new(name: String) -> Site {
        Site { name, areas: Vec::new(), opened: Vec::new() }
    }

    // 古いものから消して、max に収める
    fn trim(&mut self, max: usize) {
        while self.areas.len() > ORIGINS_MAX || self.areas.iter().map(|area| area.size).sum::<usize>() > max {
            self.areas.remove(0);
        }
    }
}

impl Sessions {
    // 一番上の文書を開いた
    pub fn visit(&mut self, top: &str) {
        if !files::own() {
            return files::session_visit(top);
        }
        self.enter(top);
        self.stay(site(top).as_deref());
    }

    // name のほかから離れた
    pub fn stay(&mut self, name: Option<&str>) {
        for left in self.staying.extract_if(.., |staying| Some(&**staying) != name).collect::<Vec<_>>() {
            self.trim(&left);
        }
    }

    // name から離れた
    pub fn leave(&mut self, name: &str) {
        self.staying.retain(|staying| staying != name);
        self.trim(name);
    }

    fn trim(&mut self, name: &str) {
        let Some(left) = self.tops.iter_mut().find(|top| top.name == name) else { return };
        for (i, site) in left.sites.iter_mut().enumerate() {
            site.trim(if i == 0 { LEFT_TOP_SIZE } else { LEFT_FRAME_SIZE });
        }
    }

    // 一番上の文書を読み込んだ。前の文書からは、まだ離れていない。開いていなかったサイトなら true
    pub fn enter(&mut self, top: &str) -> bool {
        let Some(name) = site(top).filter(|name| !self.staying.contains(name)) else { return false };
        self.staying.push(name.clone());
        let top = match self.tops.iter().position(|top| top.name == name) {
            Some(at) => self.tops.remove(at),
            None => Top { sites: [Site::new(name.clone())].into(), name },
        };
        self.tops.push(top);
        if self.tops.len() > TOPS_MAX {
            self.tops.remove(0);
        }
        true
    }

    // top の中の、出どころが by の文書が、iframe で url を読み始める。
    // 開いたサイトごとに数え、多すぎれば覚えない。リダイレクトなどで着いただけのサイトも、着いたかどうかを知られないように、覚えない
    pub fn embed(&mut self, top: &str, by: &str, url: &str) {
        let (Some(top), Some(by), Some(name)) = (site(top), site(by), site(url)) else { return };
        if !files::own() {
            return files::session_embed(&top, &by, &name);
        }
        let Some(top) = self.tops.iter_mut().find(|found| found.name == top) else { return };
        let Some(at) = top.sites.iter().position(|site| site.name == by) else { return };
        let max = match at {
            0 => FRAMES_MAX,
            _ if top.sites[0].opened.contains(&by) => INNER_MAX,
            _ => 0,
        };
        let opened = &mut top.sites[at].opened;
        if by == name || opened.contains(&name) || opened.len() >= max {
            return;
        }
        opened.push(name.clone());
        if top.sites.iter().all(|site| site.name != name) {
            top.sites.push(Site::new(name));
        }
    }

    // url と同じサイト（http と https を分けない）の分を、どのサイトの中で使ったものも消す。opened は数の上限に使うので残す
    pub fn forget(&mut self, url: &str) {
        let Some(name) = site(url) else { return };
        self.tops.iter_mut().flat_map(|top| &mut top.sites).filter(|site| host(&site.name) == host(&name)).for_each(|site| site.areas.clear());
    }

    // top は一番上の文書、origin は使う文書の出どころ
    pub fn load(&self, top: &str, origin: &str) -> Items {
        if !files::own() {
            return files::session_load(top, origin);
        }
        let find = || {
            let (top, name) = (site(top)?, site(origin)?);
            let found = self.tops.iter().find(|found| found.name == top)?.sites.iter().find(|site| site.name == name)?;
            Some(found.areas.iter().find(|area| area.origin == origin)?.items.clone())
        };
        find().unwrap_or_default()
    }

    // 上限を超えたら、同じサイトの古いものから消す
    pub fn save(&mut self, top: &str, origin: &str, items: &[(String, String)]) {
        if !files::own() {
            let kept = size(items) <= TOP_SIZE;
            return files::session_save(top, origin, if kept { items } else { &[] });
        }
        let (Some(top), Some(name)) = (site(top), site(origin)) else { return };
        let Some(at) = self.tops.iter().position(|found| found.name == top) else { return };
        let now = self.staying.contains(&top);
        let Some(i) = self.tops[at].sites.iter().position(|site| site.name == name) else { return };
        let max = match (now, i) {
            (true, 0) => TOP_SIZE,
            (true, _) => FRAME_SIZE,
            (false, 0) => LEFT_TOP_SIZE,
            (false, _) => LEFT_FRAME_SIZE,
        };
        let site = &mut self.tops[at].sites[i];
        site.areas.retain(|area| area.origin != origin);
        let size = size(items);
        if !items.is_empty() && size <= max {
            site.areas.push(Area { origin: origin.into(), size, items: items.to_vec() });
            site.trim(max);
        }
    }
}
