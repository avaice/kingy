// タイムゾーンの名前（Asia/Tokyo など）。シェルが設定を読んで SET_TIMEZONE で渡す（渡されるまでは空 = UTC）。
// 時刻の計算はアプリがする（IANA の表はアプリの側にある）
const MAX_NAME: usize = 64;

static mut NAME: [u8; MAX_NAME] = [0; MAX_NAME];
static mut NAME_LEN: usize = 0;

// 今のタイムゾーンの名前（なければ空）
pub fn name() -> &'static [u8] {
    unsafe { core::slice::from_raw_parts((&raw const NAME).cast::<u8>(), NAME_LEN) }
}

// 名前にする。名前に使えない字があれば空（UTC）
pub fn set(name: &[u8]) {
    let name = Some(name).filter(|n| n.len() <= MAX_NAME && n.iter().all(u8::is_ascii_graphic)).unwrap_or(b"");
    unsafe {
        NAME_LEN = name.len();
        core::ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut NAME).cast::<u8>(), name.len());
    }
}
