//! トラックパッドの、指の動きから操作を決める（gesture）。機器から届いたデータを指の位置に直すのは、機器のドライバがする
//!
//! 位置と長さの単位は 1/100 mm。x は右、y は下（手前）が正。割り込みの中で動くので、整数だけで計算する
#![no_std]

mod gesture;
#[cfg(test)]
mod tests;

pub use gesture::{Action, Direction, Gestures, Phase, Settings, DEFAULT_SPEED, MAX_SPEED};

pub const MAX_FINGERS: usize = 16;

// パッドの大きさ
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

// パッドに触れている所1つ
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Finger {
    pub x: i32,
    pub y: i32,
    pub size: i32, // 触れている所の長いほうの径（機器の単位の 2 倍。指で 200〜700 ほど）
}

// ある時点の、パッド全体の様子
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    fingers: [Finger; MAX_FINGERS],
    count: usize,
    pub pressed: bool, // パッドが押し込まれている
}

impl Frame {
    pub fn new(pressed: bool) -> Frame {
        Frame { fingers: [Finger { x: 0, y: 0, size: 0 }; MAX_FINGERS], count: 0, pressed }
    }

    pub fn push(&mut self, finger: Finger) {
        if let Some(slot) = self.fingers.get_mut(self.count) {
            *slot = finger;
            self.count += 1;
        }
    }

    pub fn fingers(&self) -> &[Finger] {
        &self.fingers[..self.count]
    }
}
