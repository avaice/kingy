// 親（View）と子のタスク（page::run）のやり取り。長い知らせは分けて送り、受けた側でつなぐ
use alloc::string::String;
use alloc::vec::Vec;

const MORE: u8 = b'+'; // 続きのある知らせ
const PART: usize = 8 << 10; // 1 つの長さ（カーネルがためられるのは 32KB）
pub const LIMIT: usize = 32 << 20;

// kind と body を、送る形に分ける
pub fn parts(kind: u8, body: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let last = body.len().saturating_sub(1) / PART;
    (0..=last).map(move |i| {
        let part = &body[i * PART..body.len().min((i + 1) * PART)];
        let mut data = Vec::with_capacity(1 + part.len());
        data.push(if i == last { kind } else { MORE });
        data.extend_from_slice(part);
        data
    })
}

// 分けて届いた知らせをつなぐ
#[derive(Default)]
pub struct Joiner {
    body: Vec<u8>,
    over: bool, // LIMIT を超えた。残りも最後まで捨てる
}

impl Joiner {
    // そろったら（種類, 中身）
    pub fn push(&mut self, data: &[u8]) -> Option<(u8, Vec<u8>)> {
        let (&kind, part) = data.split_first()?;
        self.over |= self.body.len() + part.len() > LIMIT;
        if self.over {
            self.body = Vec::new();
            self.over = kind == MORE;
            return None;
        }
        self.body.extend_from_slice(part);
        (kind != MORE).then(|| (kind, core::mem::take(&mut self.body)))
    }
}

// 子から親へ送る。親の受け取りが追いつくまで待つ
pub fn tell(kind: u8, body: &[u8]) {
    for data in parts(kind, body) {
        while !kingy::send(0, &data) {
            if kingy::parent().is_none() {
                kingy::exit(0);
            }
        }
    }
}

// 長さを付けて並べた値
#[derive(Default)]
pub struct Fields(pub Vec<u8>);

impl Fields {
    pub fn bytes(&mut self, value: &[u8]) -> &mut Fields {
        self.0.extend_from_slice(&(value.len() as u32).to_le_bytes());
        self.0.extend_from_slice(value);
        self
    }

    pub fn text(&mut self, value: &str) -> &mut Fields {
        self.bytes(value.as_bytes())
    }

    pub fn number(&mut self, value: u64) -> &mut Fields {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }
}

pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = u32::from_le_bytes(self.take(4)?.try_into().ok()?);
        self.take(len as usize)
    }

    pub fn text(&mut self) -> Option<String> {
        core::str::from_utf8(self.bytes()?).ok().map(String::from)
    }

    pub fn number(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}
