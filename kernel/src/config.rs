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
