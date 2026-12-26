// 手順（"key Tab" など）を、キーボードのスキャンコードとポインタのイベントにする（apprun と kingy.preview が使う）
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

pub enum Step {
    Wait(u64), // ms
    Keys(Vec<u8>),
    Pointer(Vec<u64>),
    Shot(String),
    // 要素を探して、その真ん中を押す（click #id・click text=保存）。button は 1 が左、2 が右。
    // 探すのはページの中なので、画面に出さずに動かすとき（test.json・kingy.preview）だけ使える
    Press(Target, u8),
}

pub enum Target {
    Selector(String), // CSS セレクタ
    Text(String),     // 中の文字（前後の空白を除く）がこれと同じ要素のうち、いちばん内側のもの
}

impl Target {
    fn parse(text: &str) -> Target {
        match text.strip_prefix("text=") {
            Some(text) => Target::Text(String::from(text)),
            None => Target::Selector(String::from(text)),
        }
    }
}

// (x, y) を押して離す
pub fn click(button: u8, x: i64, y: i64) -> Vec<u64> {
    vec![pointer(1, 0, 0, x, y), pointer(2, button, button, x, y), pointer(3, button, 0, x, y)]
}

// (スキャンコード, そのまま, Shift)。shared/keymap.rs と同じ US 配列
const ASCII: &[(u8, u8, u8)] = &[
    (0x02, b'1', b'!'), (0x03, b'2', b'@'), (0x04, b'3', b'#'), (0x05, b'4', b'$'), (0x06, b'5', b'%'),
    (0x07, b'6', b'^'), (0x08, b'7', b'&'), (0x09, b'8', b'*'), (0x0A, b'9', b'('), (0x0B, b'0', b')'),
    (0x0C, b'-', b'_'), (0x0D, b'=', b'+'), (0x1A, b'[', b'{'), (0x1B, b']', b'}'), (0x2B, b'\\', b'|'),
    (0x27, b';', b':'), (0x28, b'\'', b'"'), (0x29, b'`', b'~'), (0x33, b',', b'<'), (0x34, b'.', b'>'),
    (0x35, b'/', b'?'), (0x1E, b'a', b'A'), (0x30, b'b', b'B'), (0x2E, b'c', b'C'), (0x20, b'd', b'D'),
    (0x12, b'e', b'E'), (0x21, b'f', b'F'), (0x22, b'g', b'G'), (0x23, b'h', b'H'), (0x17, b'i', b'I'),
    (0x24, b'j', b'J'), (0x25, b'k', b'K'), (0x26, b'l', b'L'), (0x32, b'm', b'M'), (0x31, b'n', b'N'),
    (0x18, b'o', b'O'), (0x19, b'p', b'P'), (0x10, b'q', b'Q'), (0x13, b'r', b'R'), (0x1F, b's', b'S'),
    (0x14, b't', b'T'), (0x16, b'u', b'U'), (0x2F, b'v', b'V'), (0x11, b'w', b'W'), (0x2D, b'x', b'X'),
    (0x15, b'y', b'Y'), (0x2C, b'z', b'Z'), (0x39, b' ', b' '),
];

const SHIFT: (u8, u8) = (0x2A, 0xAA);
const CTRL: (u8, u8) = (0x1D, 0x9D);
const ALT: (u8, u8) = (0x38, 0xB8);

// 名前のキーの (拡張キーか, スキャンコード)
fn named(name: &str) -> Option<(bool, u8)> {
    let code = match name {
        "Enter" => (false, 0x1C),
        "NumpadEnter" => (true, 0x1C),
        "NumpadDivide" => (true, 0x35),
        "NumpadMultiply" => (false, 0x37),
        "NumpadSubtract" => (false, 0x4A),
        "NumpadAdd" => (false, 0x4E),
        "NumpadDecimal" => (false, 0x53),
        key if key.starts_with("Numpad") => {
            let digit = key[6..].parse::<usize>().ok()?;
            (false, *[0x52, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49].get(digit)?)
        }
        "Tab" => (false, 0x0F),
        "Escape" | "Esc" => (false, 0x01),
        "Backspace" => (false, 0x0E),
        "Space" => (false, 0x39),
        "Delete" => (true, 0x53),
        "Up" => (true, 0x48),
        "Down" => (true, 0x50),
        "Left" => (true, 0x4B),
        "Right" => (true, 0x4D),
        "Home" => (true, 0x47),
        "End" => (true, 0x4F),
        "PageUp" => (true, 0x49),
        "PageDown" => (true, 0x51),
        "Meta" => (true, 0x5B), // カーネルが、スタートメニューのためにシェルに渡す Super
        "Convert" => (false, 0x79),    // 変換（日本語入力をオンにする）
        "NonConvert" => (false, 0x7B), // 無変換（日本語入力をオフにする）
        _ => {
            let n: u8 = name.strip_prefix('F')?.parse().ok()?;
            return match n {
                1..=10 => Some((false, 0x3A + n)),
                11 => Some((false, 0x57)),
                12 => Some((false, 0x58)),
                _ => None,
            };
        }
    };
    Some(code)
}

fn char_key(c: char) -> Option<(u8, bool)> {
    let b = u8::try_from(c).ok()?;
    ASCII.iter().find_map(|&(code, normal, shifted)| match b {
        _ if b == normal => Some((code, false)),
        _ if b == shifted => Some((code, true)),
        _ => None,
    })
}

fn press(out: &mut Vec<u8>, extended: bool, code: u8, mods: &[(u8, u8)]) {
    out.extend(mods.iter().map(|m| m.0));
    for c in [code, code | 0x80] {
        if extended {
            out.push(0xE0);
        }
        out.push(c);
    }
    out.extend(mods.iter().rev().map(|m| m.1));
}

fn key(spec: &str) -> Result<Vec<u8>, String> {
    let mut parts: Vec<&str> = spec.split('+').collect();
    let last = parts.pop().filter(|k| !k.is_empty()).ok_or("no key")?;
    let mut mods = Vec::new();
    for m in parts {
        mods.push(match m {
            "Ctrl" => CTRL,
            "Shift" => SHIFT,
            "Alt" => ALT,
            _ => return Err(format!("unknown modifier {m}")),
        });
    }
    let mut out = Vec::new();
    if let Some((extended, code)) = named(last) {
        press(&mut out, extended, code, &mods);
    } else {
        let mut chars = last.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return Err(format!("unknown key {last}"));
        };
        let (code, shift) = char_key(c).ok_or(format!("unknown key {last}"))?;
        if shift {
            mods.push(SHIFT);
        }
        press(&mut out, false, code, &mods);
    }
    Ok(out)
}

// カーネルが渡すポインタのイベント（apps/kingy の poll_pointer と同じ形）
fn pointer(kind: u64, detail: u8, buttons: u8, x: i64, y: i64) -> u64 {
    kind << 48 | (detail as u64) << 40 | (buttons as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64
}

pub fn parse(step: &str) -> Result<Step, String> {
    let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
    let numbers = || rest.split_whitespace().map(|n| n.parse::<i64>().map_err(|_| format!("bad number {n}"))).collect::<Result<Vec<_>, _>>();
    match verb {
        "wait" => Ok(Step::Wait(rest.trim().parse().map_err(|_| "wait <ms>")?)),
        "key" => {
            let mut words = rest.split_whitespace();
            let codes = key(words.next().ok_or("key <name> [count]")?)?;
            let count: usize = words.next().map_or(Ok(1), str::parse).map_err(|_| "key <name> [count]")?;
            Ok(Step::Keys(codes.repeat(count)))
        }
        // 修飾キーを押したままにする（Ctrl+クリックなど）
        "hold" | "release" => {
            let (press, release) = match rest.trim() {
                "Ctrl" => CTRL,
                "Shift" => SHIFT,
                "Alt" => ALT,
                key => return Err(format!("{verb}: unknown modifier {key}")),
            };
            Ok(Step::Keys(vec![if verb == "hold" { press } else { release }]))
        }
        "text" => {
            let mut out = Vec::new();
            for c in rest.chars() {
                let (code, shift) = char_key(c).ok_or(format!("cannot type {c:?}"))?;
                press(&mut out, false, code, if shift { &[SHIFT] } else { &[] });
            }
            Ok(Step::Keys(out))
        }
        "click" | "rclick" => {
            let button = if verb == "click" { 1 } else { 2 };
            if let Ok([x, y]) = numbers().as_deref() {
                return Ok(Step::Pointer(click(button, *x, *y)));
            }
            match rest.trim() {
                "" => Err(format!("{verb} <x> <y> | {verb} <selector> | {verb} text=<text>")),
                target => Ok(Step::Press(Target::parse(target), button)),
            }
        }
        // 左ボタンを押す・押したまま動かす・離す（ドラッグ）
        "down" | "move" | "up" => {
            let [x, y] = numbers()?[..] else { return Err(format!("{verb} <x> <y>")) };
            Ok(Step::Pointer(vec![match verb {
                "down" => pointer(2, 1, 1, x, y),
                "move" => pointer(1, 0, 1, x, y),
                _ => pointer(3, 1, 0, x, y),
            }]))
        }
        "wheel" => {
            let [x, y, n] = numbers()?[..] else { return Err("wheel <x> <y> <n>".into()) };
            Ok(Step::Pointer(vec![pointer(1, 0, 0, x, y), pointer(4, n as i8 as u8, 0, x, y)]))
        }
        // トラックパッドで、2本指を置いてスクロールする（論理座標の量）
        "scroll" => {
            let [x, y, dx, dy] = numbers()?[..] else { return Err("scroll <x> <y> <dx> <dy>".into()) };
            let part = |v: i64| (v.clamp(-2047, 2047) & 0xFFF) as u64;
            Ok(Step::Pointer(vec![pointer(1, 0, 0, x, y), part(dy) << 52 | part(dx) << 36 | pointer(6, 0, 1, x, y)]))
        }
        "shot" if !rest.trim().is_empty() => Ok(Step::Shot(rest.trim().to_string())),
        _ => Err("unknown step (wait, key, text, click, rclick, down, move, up, wheel, scroll, shot)".into()),
    }
}
