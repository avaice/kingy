// USB メモリの system/config/ に置く設定ファイル。「key=値」を1行ずつ書く
use crate::fat32::Fat32;

// path のファイルを buf に入るだけ読む
pub fn read<'a>(fs: &Fat32, path: &[u8], buf: &'a mut [u8]) -> Option<&'a [u8]> {
    let entry = fs.open(path).filter(|entry| !entry.dir)?;
    let len = fs.read_into(&entry, buf)?.min(buf.len());
    Some(&buf[..len])
}

// 「key=値」の行の値
pub fn value<'a>(text: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    text.split(|&c| c == b'\n').find_map(|line| {
        Some(line.trim_ascii().strip_prefix(key)?.trim_ascii_start().strip_prefix(b"=")?.trim_ascii_start())
    })
}

// 「key=値」の行の値。値の前後の空白も値に含める（パスワードなど）
pub fn exact<'a>(text: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    text.split(|&c| c == b'\n').find_map(|line| line.strip_suffix(b"\r").unwrap_or(line).strip_prefix(key)?.strip_prefix(b"="))
}

// 「key=数字」の行の値
pub fn number(text: &[u8], key: &[u8]) -> Option<usize> {
    core::str::from_utf8(value(text, key)?).ok()?.parse().ok()
}

// buf の len バイト目から「key=数字」の行を書いて、次に書く位置を返す。入りきらなければ None
pub fn put(buf: &mut [u8], len: usize, key: &[u8], mut value: usize) -> Option<usize> {
    let mut digits = [0; 20];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let mut end = len;
    for part in [key, b"=", &digits[start..], b"\n"] {
        buf.get_mut(end..end + part.len())?.copy_from_slice(part);
        end += part.len();
    }
    Some(end)
}
