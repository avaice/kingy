// ThinkPad の、本体が持っている音量
// T60・X60・X61 のころの ThinkPad は、音量ボタンを OS ではなく本体の回路（EC）が処理して、スピーカーの手前で音量を変える。
// ボタンを押したことは OS に届かないので、EC の音量をカーネルに時々読んでもらい、変わっていたら画面に出してもらう
#![no_std]
#![no_main]

use driver::{Pci, Volume, api};

// EC は PCI の機器ではないので、EC がつながっている ISA ブリッジの持ち主で ThinkPad かを見分ける
driver::driver! {
    class: driver::class::ISA_BRIDGE,
    ids: [],
    probe: probe,
}

const OWNER: u8 = 0x2C;   // PCI の設定のうち、機器を組み込んだメーカー
const LENOVO: u16 = 0x17AA;
const IBM: u16 = 0x1014;

const EC_DATA: u16 = 0x62;
const EC_COMMAND: u16 = 0x66; // 読むと状態（bit0 = 読める値がある、bit1 = 前に書いたものを処理中）
const EC_READ: u8 = 0x80;
const EC_VOLUME: u8 = 0x30;   // 下位 4bit = 音量（0〜14）、bit6 = 消音
const VOLUME_MAX: usize = 14;
const SPIN: usize = 5000;     // EC の返事を待つ回数（割り込みの中から読むので、時間では待てない）

fn probe(pci: Pci) -> bool {
    let owner = pci.read(OWNER) as u16;
    if (owner != LENOVO && owner != IBM) || volume().is_none() {
        return false;
    }
    api::register_volume(volume);
    true
}

// 音量を持たない機種では、同じ番地に別の値が入っている。音量として読めない値なら None
fn volume() -> Option<Volume> {
    let value = read_ec(EC_VOLUME)?;
    let level = (value & 0x0F) as usize;
    (value & 0xB0 == 0 && level <= VOLUME_MAX).then_some(Volume { level, max: VOLUME_MAX, muted: value & 0x40 != 0 })
}

// EC の addr 番の値
fn read_ec(addr: u8) -> Option<u8> {
    let wait = |mask: u8, want: u8| (0..SPIN).any(|_| unsafe { api::inb(EC_COMMAND) } & mask == want);
    unsafe {
        if !wait(2, 0) {
            return None;
        }
        api::outb(EC_COMMAND, EC_READ);
        if !wait(2, 0) {
            return None;
        }
        api::outb(EC_DATA, addr);
        if !wait(1, 1) {
            return None;
        }
        Some(api::inb(EC_DATA))
    }
}
