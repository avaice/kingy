// 1 つのウィンドウの sessionStorage。ウィンドウを閉じるまでメモリに持ち、ファイルには残さない。
// iframe の分は、一番上の文書のサイトごとに分ける
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use fetch::Url;

use crate::guard;

pub const ORIGINS_MAX: usize = 100; // 1 つのサイトの、出どころの数
pub const SIZE_MAX: usize = 16 << 20; // 1 つのサイトの大きさ（使うメモリ。byte）
pub const FRAME_MAX: usize = 4 << 20; // 別のサイトの中の iframe なら
pub const SITES_MAX: usize = 8;       // サイトの数。開いたページと iframe で別に数える

type Items = Vec<(String, String)>;

struct Area {
    top: String,  // 一番上の文書のサイト
    site: String, // origin のサイト
    origin: String,
    size: usize,
    items: Items,
}

// 書いた順
#[derive(Default)]
pub struct Sessions(Vec<Area>);

// 出どころを持たない文書のものなら None
fn site(origin: &str) -> Option<String> {
    let url = Url::parse(origin, None).ok()?;
    Some(format!("{}://{}", url.scheme(), guard::site(url.host().unwrap_or(""))))
}

// 使うメモリ。String の分と、確保のたびに要る分も数える
fn size(items: &[(String, String)]) -> usize {
    items.iter().map(|(key, value)| key.len() + value.len() + size_of::<(String, String)>() + 32).sum()
}

impl Sessions {
    // top は一番上の文書、origin は使う文書の出どころ
    pub fn load(&self, top: &str, origin: &str) -> Items {
        let Some(top) = site(top) else { return Vec::new() };
        self.0.iter().find(|area| area.top == top && area.origin == origin).map_or(Vec::new(), |area| area.items.clone())
    }

    // 上限を超えたら、同じサイトの古いものから消す。ほかのサイトが書いた量では消えず、消えたことから量を知られることもない
    pub fn save(&mut self, top: &str, origin: &str, items: &[(String, String)]) {
        let (Some(top), Some(site)) = (site(top), site(origin)) else { return };
        self.0.retain(|area| area.top != top || area.origin != origin);
        let size = size(items);
        let max = if top == site { SIZE_MAX } else { FRAME_MAX };
        if items.is_empty() || size > max {
            return;
        }
        self.0.push(Area { top: top.clone(), site: site.clone(), origin: origin.into(), size, items: items.to_vec() });
        let own = |area: &&Area| area.top == top && area.site == site;
        while self.0.iter().filter(own).count() > ORIGINS_MAX || self.0.iter().filter(own).map(|area| area.size).sum::<usize>() > max {
            let Some(at) = self.0.iter().position(|area| own(&area)) else { return };
            self.0.remove(at);
        }
        self.drop_sites(top != site);
    }

    // サイトが多すぎれば、最後に書いたのが古いものから消す。iframe が書いた数では、開いたページのものは消えない
    fn drop_sites(&mut self, frame: bool) {
        let mut sites: Vec<(&str, &str)> = Vec::new(); // 新しい順
        for area in self.0.iter().rev().filter(|area| (area.top != area.site) == frame) {
            if !sites.contains(&(&area.top, &area.site)) {
                sites.push((&area.top, &area.site));
            }
        }
        if let Some((top, site)) = sites.get(SITES_MAX).map(|(top, site)| (String::from(*top), String::from(*site))) {
            self.0.retain(|area| area.top != top || area.site != site);
        }
    }
}
