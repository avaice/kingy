//! QR コード
use alloc::vec;
use alloc::vec::Vec;
use qrcodegen_no_heap::{QrCode, QrCodeEcc, QrSegment, QrSegmentMode, Version};

const LARGEST: Version = Version::new(15);

/// 1 辺のマスの数と、黒いマス（左上から横の順）。入らなければ None
pub fn encode(url: &str) -> Option<(usize, Vec<bool>)> {
    // 先頭は英数字、後ろは数字だけなので、分けて書くと小さくなる
    let split = url.find(|c: char| c.is_ascii_digit()).unwrap_or(url.len());
    let (head, digits) = url.split_at(split);
    let mut first = vec![0; QrSegment::calc_buffer_size(QrSegmentMode::Alphanumeric, head.len())?];
    let mut second = vec![0; QrSegment::calc_buffer_size(QrSegmentMode::Numeric, digits.len())?];
    if !QrSegment::is_alphanumeric(head) || !QrSegment::is_numeric(digits) {
        return None;
    }
    let segments = [QrSegment::make_alphanumeric(head, &mut first), QrSegment::make_numeric(digits, &mut second)];
    let (mut work, mut out) = (vec![0; LARGEST.buffer_len()], vec![0; LARGEST.buffer_len()]);
    let (len, level, version) = QrCode::encode_segments_to_codewords(&segments, &mut out, QrCodeEcc::Medium, Version::MIN, LARGEST, true).ok()?;
    let code = QrCode::encode_codewords(&mut out, len, &mut work, level, version, None);
    let size = code.size();
    Some((size as usize, (0..size * size).map(|i| code.get_module(i % size, i / size)).collect()))
}
