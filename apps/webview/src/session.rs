// 1 つのウィンドウの sessionStorage。ウィンドウを閉じるまでメモリに持ち、ファイルには残さない。
// 一番上の文書のサイトごとに分け、その中を、使う文書のサイトごとに分ける。
// 上限は、ほかのサイトが書いた量や書いたかどうかを知られないように、サイトごとに決めた大きさと、開いた数で決める
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use fetch::Url;

use crate::guard;

pub const TOPS_MAX: usize = 50; // 一番上の文書のサイトの数
pub const FRAMES_MAX: usize = 32; // 1 つの一番上のサイトの中の、iframe のサイトの数
pub const ORIGINS_MAX: usize = 100; // 1 つのサイトの、出どころの数

// 1 つのサイトの大きさ（使うメモリ。byte）。離れると小さくする
pub const TOP_SIZE: usize = 16 << 20;
pub const FRAME_SIZE: usize = 512 << 10;
pub const LEFT_TOP_SIZE: usize = 1 << 20;
pub const LEFT_FRAME_SIZE: usize = 32 << 10;

type Items = Vec<(String, String)>;

struct Area {
    origin: String,
    size: usize,
    items: Items,
}

// 使う文書の 1 つのサイト。areas は書いた順
struct Site {
    name: String,
    areas: Vec<Area>,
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
    staying: bool, // 最後のものが、今開いている
}

// 出どころを持たない文書のものなら None
fn site(origin: &str) -> Option<String> {
    let url = Url::parse(origin, None).ok()?;
    Some(format!("{}://{}", url.scheme(), guard::site(url.host().unwrap_or(""))))
}

// 使うメモリ。String の分と、確保のたびに要る分も数える
fn size(items: &[(String, String)]) -> usize {
    items.iter().map(|(key, value)| key.len() + value.len() + size_of::<(String, String)>() + 32).sum()
}

impl Site {
    fn new(name: String) -> Site {
        Site { name, areas: Vec::new() }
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
        let name = site(top);
        if self.staying && self.tops.last().map(|top| &top.name) == name.as_ref() {
            return;
        }
        if let Some(left) = self.tops.last_mut().filter(|_| self.staying) {
            for (i, site) in left.sites.iter_mut().enumerate() {
                site.trim(if i == 0 { LEFT_TOP_SIZE } else { LEFT_FRAME_SIZE });
            }
        }
        self.staying = name.is_some();
        let Some(name) = name else { return };
        let top = match self.tops.iter().position(|top| top.name == name) {
            Some(at) => self.tops.remove(at),
            None => Top { sites: [Site::new(name.clone())].into(), name },
        };
        self.tops.push(top);
        if self.tops.len() > TOPS_MAX {
            self.tops.remove(0);
        }
    }

    // top の中の iframe に、出どころが origin の文書を開いた。サイトが多すぎれば、その分は覚えない
    pub fn embed(&mut self, top: &str, origin: &str) {
        let (Some(top), Some(name)) = (site(top), site(origin)) else { return };
        if let Some(top) = self.tops.iter_mut().find(|found| found.name == top)
            && top.sites.len() <= FRAMES_MAX
            && top.sites.iter().all(|site| site.name != name)
        {
            top.sites.push(Site::new(name));
        }
    }

    // top は一番上の文書、origin は使う文書の出どころ
    pub fn load(&self, top: &str, origin: &str) -> Items {
        let find = || {
            let (top, name) = (site(top)?, site(origin)?);
            let found = self.tops.iter().find(|found| found.name == top)?.sites.iter().find(|site| site.name == name)?;
            Some(found.areas.iter().find(|area| area.origin == origin)?.items.clone())
        };
        find().unwrap_or_default()
    }

    // 上限を超えたら、同じサイトの古いものから消す
    pub fn save(&mut self, top: &str, origin: &str, items: &[(String, String)]) {
        let (Some(top), Some(name)) = (site(top), site(origin)) else { return };
        let Some(at) = self.tops.iter().position(|found| found.name == top) else { return };
        let now = self.staying && at + 1 == self.tops.len();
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
