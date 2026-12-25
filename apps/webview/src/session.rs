// 1 つのウィンドウの sessionStorage。ウィンドウを閉じるまでメモリに持ち、ファイルには残さない。
// iframe の分は、一番上の文書のサイトごとに分ける
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use fetch::Url;

use crate::guard;

pub const ORIGINS_MAX: usize = 100;
pub const SIZE_MAX: usize = 32 << 20; // 全体（byte）

type Items = Vec<(String, String)>;

struct Area {
    top: String,
    origin: String,
    size: usize,
    items: Items,
}

// 書いた順
#[derive(Default)]
pub struct Sessions(Vec<Area>);

// 出どころを持たない文書のものなら None
fn site(top: &str) -> Option<String> {
    let url = Url::parse(top, None).ok()?;
    Some(format!("{}://{}", url.scheme(), guard::site(url.host().unwrap_or(""))))
}

impl Sessions {
    // top は一番上の文書、origin は使う文書の出どころ
    pub fn load(&self, top: &str, origin: &str) -> Items {
        let Some(top) = site(top) else { return Vec::new() };
        self.0.iter().find(|area| area.top == top && area.origin == origin).map_or(Vec::new(), |area| area.items.clone())
    }

    // 上限を超えたら、古いものから消す
    pub fn save(&mut self, top: &str, origin: &str, items: &[(String, String)]) {
        let Some(top) = site(top) else { return };
        self.0.retain(|area| area.top != top || area.origin != origin);
        let size = items.iter().map(|(key, value)| key.len() + value.len()).sum();
        if items.is_empty() || size > SIZE_MAX {
            return;
        }
        self.0.push(Area { top, origin: origin.into(), size, items: items.to_vec() });
        while self.0.len() > ORIGINS_MAX || self.0.iter().map(|area| area.size).sum::<usize>() > SIZE_MAX {
            self.0.remove(0);
        }
    }
}
