//! スクリプトが動く場所。実機の画面（Live）か、メモリの上の仮の画面（headless.rs）

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use icecript::HostError;
use kingy::ui::{Key, Keyboard, poll_key};

pub trait Env {
    fn size(&self) -> (u64, u64);
    fn rect(&mut self, x: u64, y: u64, w: u64, h: u64, color: u8);
    fn text(&mut self, x: u64, y: u64, text: &str, color: u8, small: bool);
    /// 押されたキーを keys に足す
    fn pump(&mut self, keys: &mut VecDeque<Key>);
    /// 描いたものを見せて、次のフレームまで待つ。graphical でなければ、見せるだけの処理はしない
    fn frame(&mut self, graphical: bool, keys: &mut VecDeque<Key>) -> Result<(), HostError>;
    fn sleep(&mut self, ms: u64, keys: &mut VecDeque<Key>) -> Result<(), HostError>;
    /// キーが 1 つ以上たまるまで待つ
    fn wait_key(&mut self, keys: &mut VecDeque<Key>) -> Result<(), HostError>;
    /// スクリプトを始めてからの秒数
    fn time(&self) -> f64;
    /// 画面に最初に描く前の準備
    fn start(&mut self, _graphical: bool) {}
    /// ダイアログを出す前（entering）と後に呼ぶ。描きかけの画面を見せてから、上に重ねられるようにする
    fn modal(&mut self, _graphical: bool, _entering: bool) {}
    /// kingy::ui の部品を描く間、描き先をこの場所にする
    fn scoped(&mut self, f: &mut dyn FnMut());
}

const FRAME_RATE: u64 = 30;

pub struct Live {
    keyboard: Keyboard,
    start: u64,
    next_frame: u64,
}

impl Live {
    pub fn new() -> Self {
        Self { keyboard: Keyboard::new(), start: kingy::ticks(), next_frame: kingy::ticks() }
    }

    fn wait_until(&mut self, deadline: u64, keys: &mut VecDeque<Key>) {
        loop {
            self.pump(keys);
            if kingy::ticks() >= deadline {
                break;
            }
        }
    }
}

// 画面に出せる長さ（1回 256 バイトまで）に、文字の途中では切らずに切る
fn clip(text: &str) -> Vec<u8> {
    let mut end = text.len().min(255);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.as_bytes()[..end].to_vec()
}

impl Env for Live {
    fn size(&self) -> (u64, u64) {
        kingy::screen_size()
    }

    fn rect(&mut self, x: u64, y: u64, w: u64, h: u64, color: u8) {
        kingy::rect(x, y, w, h, color);
    }

    fn text(&mut self, x: u64, y: u64, text: &str, color: u8, small: bool) {
        let bytes = clip(text);
        if small {
            kingy::print_small(&bytes, x, y, color);
        } else {
            kingy::print(&bytes, x, y, color);
        }
    }

    fn pump(&mut self, keys: &mut VecDeque<Key>) {
        while let Some(key) = poll_key(&mut self.keyboard) {
            if keys.len() < 64 {
                keys.push_back(key);
            }
        }
    }

    fn start(&mut self, graphical: bool) {
        if graphical {
            kingy::begin_frame();
        }
    }

    fn frame(&mut self, graphical: bool, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        if graphical {
            kingy::present_frame();
        }
        let period = (kingy::ticks_per_second() / FRAME_RATE).max(1);
        let deadline = self.next_frame + period;
        self.wait_until(deadline, keys);
        let now = kingy::ticks();
        // 遅れたときは、遅れを取り戻そうとせず、いまから数え直す
        self.next_frame = if now > deadline + period { now } else { deadline };
        if graphical {
            kingy::begin_frame();
        }
        Ok(())
    }

    fn sleep(&mut self, ms: u64, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        let deadline = kingy::ticks() + ms * kingy::ticks_per_second() / 1000;
        self.wait_until(deadline, keys);
        Ok(())
    }

    fn wait_key(&mut self, keys: &mut VecDeque<Key>) -> Result<(), HostError> {
        while keys.is_empty() {
            self.pump(keys);
        }
        Ok(())
    }

    fn scoped(&mut self, f: &mut dyn FnMut()) {
        f(); // 部品は、そのまま画面に描く
    }

    fn modal(&mut self, graphical: bool, entering: bool) {
        if graphical {
            if entering {
                kingy::present_frame(); // これ以降は、画面に直接描く
            } else {
                kingy::begin_frame();
            }
        }
    }

    fn time(&self) -> f64 {
        kingy::ticks().wrapping_sub(self.start) as f64 / kingy::ticks_per_second() as f64
    }
}

pub fn key_name(key: Key) -> Option<String> {
    use alloc::string::ToString;
    Some(match key {
        Key::Character(b' ') => "Space".to_string(),
        Key::Character(c) => (c as char).to_string(),
        Key::Enter => "Enter".to_string(),
        Key::Backspace => "Backspace".to_string(),
        Key::Delete => "Delete".to_string(),
        Key::Tab => "Tab".to_string(),
        Key::BackTab => "BackTab".to_string(),
        Key::Escape => "Escape".to_string(),
        Key::Up => "Up".to_string(),
        Key::Down => "Down".to_string(),
        Key::Left => "Left".to_string(),
        Key::Right => "Right".to_string(),
        Key::Home => "Home".to_string(),
        Key::End => "End".to_string(),
        Key::PageUp => "PageUp".to_string(),
        Key::PageDown => "PageDown".to_string(),
        Key::ShiftLeft => "ShiftLeft".to_string(),
        Key::ShiftRight => "ShiftRight".to_string(),
        Key::F1 => "F1".to_string(),
        Key::F2 => "F2".to_string(),
        Key::F3 => "F3".to_string(),
        Key::F4 => "F4".to_string(),
        Key::F5 => "F5".to_string(),
        Key::F6 => "F6".to_string(),
        Key::F7 => "F7".to_string(),
        Key::F8 => "F8".to_string(),
        Key::F9 => "F9".to_string(),
        Key::F10 => "F10".to_string(),
        Key::F11 => "F11".to_string(),
        Key::F12 => "F12".to_string(),
        Key::Kana(_) | Key::Click { .. } | Key::Meta => return None,
    })
}

/// key_name の逆。台本のキーの名前から Key にする
pub fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c.is_ascii().then_some(Key::Character(c as u8));
    }
    Some(match name {
        "Space" => Key::Character(b' '),
        "Enter" => Key::Enter,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Tab" => Key::Tab,
        "BackTab" => Key::BackTab,
        "Escape" => Key::Escape,
        "Up" => Key::Up,
        "Down" => Key::Down,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ShiftLeft" => Key::ShiftLeft,
        "ShiftRight" => Key::ShiftRight,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        _ => return None,
    })
}
