// Mac の窓に画面を出し、キーボードとマウスをカーネルと同じ形にして渡す（--window）
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(16);
const WHEEL_STEP: f32 = 3.0; // ホイール 1 目盛りにする量

pub struct View {
    window: Window,
    size: (usize, usize),
    last: Instant,
    held: Vec<Key>,
    at: (i64, i64),
    buttons: u8,
    inside: bool,
    wheel: f32,
}

// (拡張キーか, スキャンコード)。US 配列の位置。Command は Ctrl にする
fn scancode(key: Key) -> Option<(bool, u8)> {
    use Key::*;
    Some(match key {
        Key1 => (false, 0x02), Key2 => (false, 0x03), Key3 => (false, 0x04), Key4 => (false, 0x05), Key5 => (false, 0x06),
        Key6 => (false, 0x07), Key7 => (false, 0x08), Key8 => (false, 0x09), Key9 => (false, 0x0A), Key0 => (false, 0x0B),
        Q => (false, 0x10), W => (false, 0x11), E => (false, 0x12), R => (false, 0x13), T => (false, 0x14),
        Y => (false, 0x15), U => (false, 0x16), I => (false, 0x17), O => (false, 0x18), P => (false, 0x19),
        A => (false, 0x1E), S => (false, 0x1F), D => (false, 0x20), F => (false, 0x21), G => (false, 0x22),
        H => (false, 0x23), J => (false, 0x24), K => (false, 0x25), L => (false, 0x26),
        Z => (false, 0x2C), X => (false, 0x2D), C => (false, 0x2E), V => (false, 0x2F), B => (false, 0x30),
        N => (false, 0x31), M => (false, 0x32),
        Minus => (false, 0x0C), Equal => (false, 0x0D), LeftBracket => (false, 0x1A), RightBracket => (false, 0x1B),
        Backslash => (false, 0x2B), Semicolon => (false, 0x27), Apostrophe => (false, 0x28), Backquote => (false, 0x29),
        Comma => (false, 0x33), Period => (false, 0x34), Slash => (false, 0x35),
        Escape => (false, 0x01), Backspace => (false, 0x0E), Tab => (false, 0x0F), Enter => (false, 0x1C),
        Space => (false, 0x39), CapsLock => (false, 0x3A),
        F1 => (false, 0x3B), F2 => (false, 0x3C), F3 => (false, 0x3D), F4 => (false, 0x3E), F5 => (false, 0x3F),
        F6 => (false, 0x40), F7 => (false, 0x41), F8 => (false, 0x42), F9 => (false, 0x43), F10 => (false, 0x44),
        F11 => (false, 0x57), F12 => (false, 0x58),
        LeftShift => (false, 0x2A), RightShift => (false, 0x36),
        LeftCtrl | LeftSuper => (false, 0x1D), RightCtrl | RightSuper => (true, 0x1D),
        LeftAlt => (false, 0x38), RightAlt => (true, 0x38),
        Insert => (true, 0x52), Delete => (true, 0x53), Home => (true, 0x47), End => (true, 0x4F),
        PageUp => (true, 0x49), PageDown => (true, 0x51),
        Up => (true, 0x48), Down => (true, 0x50), Left => (true, 0x4B), Right => (true, 0x4D),
        NumPad1 => (false, 0x4F), NumPad2 => (false, 0x50), NumPad3 => (false, 0x51),
        NumPad4 => (false, 0x4B), NumPad5 => (false, 0x4C), NumPad6 => (false, 0x4D),
        NumPad7 => (false, 0x47), NumPad8 => (false, 0x48), NumPad9 => (false, 0x49), NumPad0 => (false, 0x52),
        NumPadEnter => (true, 0x1C),
        _ => return None,
    })
}

fn push_key(keys: &mut VecDeque<u8>, key: Key, release: bool) {
    if let Some((extended, code)) = scancode(key) {
        if extended {
            keys.push_back(0xE0);
        }
        keys.push_back(if release { code | 0x80 } else { code });
    }
}

// カーネルが渡すポインタのイベント（apps/kingy の poll_pointer と同じ形）
fn pointer(kind: u64, detail: u8, buttons: u8, (x, y): (i64, i64)) -> u64 {
    kind << 48 | (detail as u64) << 40 | (buttons as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64
}

impl View {
    pub fn open(title: &str, (width, height): (usize, usize)) -> Result<View, String> {
        let window = Window::new(title, width, height, WindowOptions::default()).map_err(|e| e.to_string())?;
        Ok(View { window, size: (width, height), last: Instant::now() - FRAME, held: Vec::new(), at: (-1, -1), buttons: 0, inside: false, wheel: 0.0 })
    }

    // 開き直す（minifb の窓は大きさを変えられない）
    pub fn resize(&mut self, title: &str, (width, height): (usize, usize)) {
        if let Ok(window) = Window::new(title, width, height, WindowOptions::default()) {
            (self.window, self.size) = (window, (width, height));
        }
    }

    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    // アプリが入力を待っている: 16ms ごとに画面を出して入力を受け取る。それまでは少し休む
    pub fn idle(&mut self, pixels: &[u32], keys: &mut VecDeque<u8>, pointers: &mut VecDeque<u64>) {
        if self.last.elapsed() < FRAME {
            std::thread::sleep(Duration::from_millis(1));
            return;
        }
        self.last = Instant::now();
        let _ = self.window.update_with_buffer(pixels, self.size.0, self.size.1);
        self.keyboard(keys);
        self.mouse(pointers);
    }

    fn keyboard(&mut self, keys: &mut VecDeque<u8>) {
        for key in self.window.get_keys_pressed(KeyRepeat::Yes) {
            push_key(keys, key, false);
            if !self.held.contains(&key) {
                self.held.push(key);
            }
        }
        let down = self.window.get_keys();
        let released: Vec<Key> = self.held.iter().copied().filter(|k| !down.contains(k)).collect();
        for key in released {
            push_key(keys, key, true);
            self.held.retain(|k| *k != key);
        }
    }

    fn mouse(&mut self, pointers: &mut VecDeque<u64>) {
        let Some((x, y)) = self.window.get_unscaled_mouse_pos(MouseMode::Pass) else { return };
        let at = (x as i64, y as i64);
        let inside = at.0 >= 0 && at.1 >= 0 && (at.0 as usize) < self.size.0 && (at.1 as usize) < self.size.1;
        let buttons = u8::from(self.window.get_mouse_down(MouseButton::Left)) | u8::from(self.window.get_mouse_down(MouseButton::Right)) << 1;
        if at != self.at && (inside || self.buttons != 0) {
            pointers.push_back(pointer(1, 0, self.buttons, at));
        }
        for bit in [1u8, 2] {
            match (self.buttons & bit != 0, buttons & bit != 0) {
                (false, true) if inside => {
                    self.buttons |= bit;
                    pointers.push_back(pointer(2, bit, self.buttons, at));
                }
                (true, false) => {
                    self.buttons &= !bit;
                    pointers.push_back(pointer(3, bit, self.buttons, at));
                }
                _ => {}
            }
        }
        if let Some((_, dy)) = self.window.get_scroll_wheel().filter(|_| inside) {
            self.wheel -= dy;
            let steps = (self.wheel / WHEEL_STEP).trunc();
            if steps != 0.0 {
                self.wheel -= steps * WHEEL_STEP;
                pointers.push_back(pointer(4, steps.clamp(-127.0, 127.0) as i8 as u8, self.buttons, at));
            }
        }
        if self.inside && !inside && self.buttons == 0 {
            pointers.push_back(pointer(5, 0, 0, at));
        }
        self.inside = inside;
        self.at = at;
    }
}
