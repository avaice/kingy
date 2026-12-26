#![no_std]

extern crate alloc;

mod bank;
mod effects;
mod midi;
mod synth;

pub use bank::{BANK_LIMIT, BANK_PATH, Bank};
pub use midi::Song;
pub use synth::{ChannelView, Playback, View};

pub const AUDIO_RATE: usize = 48000;

#[cfg(test)]
const BUILTIN_BANK: &[u8] = include_bytes!("../../../assets/kingygm/KingyGM.kgm");
