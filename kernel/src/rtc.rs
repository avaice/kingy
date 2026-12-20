// CMOS の時計（RTC）から、今の日時を UNIX 時間（1970年1月1日 0時からの秒）で読む
// QEMU は世界標準時（UTC）。実機は BIOS の設定しだいで、日本時間のこともある
use crate::io::{inb, outb};

fn read(reg: u8) -> u8 {
    unsafe {
        outb(0x70, reg); // 読みたいレジスタの番号
        inb(0x71)
    }
}

// 秒, 分, 時, 日, 月, 年, 世紀
fn snapshot() -> [u8; 7] {
    while read(0x0A) & 0x80 != 0 {} // 時計が進んでいる最中は待つ
    [read(0x00), read(0x02), read(0x04), read(0x07), read(0x08), read(0x09), read(0x32)]
}

pub fn now() -> u64 {
    // 読んでいる途中で繰り上がることがあるので、2回続けて同じ値になるまで読む
    let mut time = snapshot();
    loop {
        let again = snapshot();
        if again == time {
            break;
        }
        time = again;
    }

    let status = read(0x0B);
    let bcd = status & 0x04 == 0;     // 0 なら 16進数の見た目で10進数を表す形（0x59 = 59）
    let hour12 = status & 0x02 == 0;  // 0 なら 12時間表示
    let decode = |v: u8| if bcd { (v & 0x0F) + (v >> 4) * 10 } else { v } as u64;

    let pm = time[2] & 0x80 != 0;
    let mut hour = decode(time[2] & 0x7F);
    if hour12 {
        hour %= 12;
        if pm {
            hour += 12;
        }
    }
    let century = match decode(time[6]) {
        c @ 19..=21 => c,
        _ => 20, // 世紀のレジスタがない機種
    };
    let year = century * 100 + decode(time[5]);
    let days = days_from_civil(year, decode(time[4]), decode(time[3]));
    days * 86400 + hour * 3600 + decode(time[1]) * 60 + decode(time[0])
}

// 年月日から、1970年1月1日からの日数を出す（グレゴリオ暦）
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;                                   // 400年周期の何年目か
    let mp = (month + 9) % 12;                                 // 3月を0とした月
    let doy = (153 * mp + 2) / 5 + day - 1;                    // 3月1日から何日目か
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;           // 400年周期の何日目か
    era * 146097 + doe - 719468                                // 719468 = 0000年3月1日から1970年1月1日までの日数
}
