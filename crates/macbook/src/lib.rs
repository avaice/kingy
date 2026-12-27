#![no_std]

pub mod keyboard;
pub mod light;
pub mod lpss;
pub mod smc;
pub mod topcase;
pub mod trackpad;
#[cfg(test)]
#[path = "../../driver/src/usage.rs"] // driver は x86 でしかビルドできず、テストが動かなくなるので、番号だけを使う
mod usage;
