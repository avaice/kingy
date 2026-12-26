// Intel 915GM〜GM45 のノートの液晶を、パネル本来の解像度にする。スリープ中は電源を切る
// この世代の BIOS は、パネル本来の解像度のモードを持っていないことがある。
// 液晶はいつもパネル本来の画素数で動いていて、BIOS のモードの画面は GPU が引き伸ばして映している。
// 引き伸ばしをやめて、画面をパネルと同じ大きさにすれば、本来の解像度になる
#![no_std]
#![no_main]

use driver::{Pci, api};
use core::ptr::{read_volatile, write_volatile};

const GEN4: [u16; 3] = [0x2A02, 0x2A12, 0x2A42]; // 965GM 以降は、プレーンのレジスタが少し違う

driver::driver! {
    class: driver::class::DISPLAY,
    ids: [
        (0x8086, 0x2592), // 915GM
        (0x8086, 0x27A2), // 945GM
        (0x8086, 0x27AE), // 945GME
        (0x8086, 0x2A02), // 965GM（ThinkPad X61）
        (0x8086, 0x2A12), // 965GME
        (0x8086, 0x2A42), // GM45
    ],
    probe: probe,
}

// レジスタの位置
// パイプ = 液晶に送る信号を作るところ、プレーン = 画面のメモリを読んでパイプに流すところ。
// どちらも A と B があり、B のレジスタは +0x1000 の位置にある
const HTOTAL: usize = 0x60000;       // 下位12bit = 液晶に送っている幅 - 1
const VTOTAL: usize = 0x6000C;       // 下位12bit = 液晶に送っている高さ - 1
const PIPESRC: usize = 0x6001C;      // 画面の大きさ（(幅 - 1) << 16 | (高さ - 1)）
const LVDS: usize = 0x61180;         // 液晶への出力
const PP_CONTROL: usize = 0x61204;   // 液晶の電源
const PFIT_CONTROL: usize = 0x61230; // 引き伸ばし
const DSPCNTR: usize = 0x70180;      // プレーンの設定
const DSPADDR: usize = 0x70184;      // 画面のメモリの位置（965GM 以降は、DSPSURF からのずれ）
const DSPSTRIDE: usize = 0x70188;    // 1行のバイト数
const DSPPOS: usize = 0x7018C;       // プレーンを置く位置（915GM・945GM だけ）
const DSPSIZE: usize = 0x70190;      // プレーンの大きさ（915GM・945GM だけ。(高さ - 1) << 16 | (幅 - 1)）
const DSPSURF: usize = 0x7019C;      // 画面のメモリの位置（965GM 以降だけ）
const REGS_SIZE: usize = 0x80000;

const ENABLE: u32 = 1 << 31;      // LVDS・PFIT_CONTROL・DSPCNTR に共通
const POWER_ON: u32 = 1 << 0;     // PP_CONTROL
const LVDS_PIPE_B: u32 = 1 << 30; // 液晶につながっているのがパイプ B
const SIZE_MASK: u32 = 0xFFF;
const PITCH_ALIGN: usize = 64;    // 1行のバイト数は 64 の倍数にする決まり

static mut REGS: usize = 0;
static mut IS_GEN4: bool = false;

fn read(reg: usize) -> u32 {
    unsafe { read_volatile((REGS + reg) as *const u32) }
}

fn write(reg: usize, value: u32) {
    unsafe { write_volatile((REGS + reg) as *mut u32, value) }
}

struct Panel {
    pipe: usize,  // レジスタの位置に足す値（A なら 0、B なら 0x1000）
    plane: usize, // 同上
    width: usize,
    height: usize,
    pitch: usize,
}

// 引き伸ばして映しているなら、パネル本来の大きさと、そこにつながっているパイプとプレーン
fn panel() -> Option<Panel> {
    let lvds = read(LVDS);
    if lvds & ENABLE == 0 || read(PFIT_CONTROL) & ENABLE == 0 {
        return None;
    }
    let pipe = if lvds & LVDS_PIPE_B != 0 { 0x1000 } else { 0 };
    let width = (read(HTOTAL + pipe) & SIZE_MASK) as usize + 1;
    let height = (read(VTOTAL + pipe) & SIZE_MASK) as usize + 1;
    let source = read(PIPESRC + pipe);
    let source = (((source >> 16) & SIZE_MASK) as usize + 1, (source & SIZE_MASK) as usize + 1);
    if source.0 > width || source.1 > height || source == (width, height) {
        return None;
    }
    let plane = [0, 0x1000].into_iter().find(|&plane| {
        let control = read(DSPCNTR + plane);
        control & ENABLE != 0 && ((control >> 24) & 0b11) as usize == pipe >> 12 // 24〜25bit = 流す先のパイプ
    })?;
    let pitch = (width * 4 + PITCH_ALIGN - 1) & !(PITCH_ALIGN - 1);
    let start = read(DSPADDR + plane) as usize + if unsafe { IS_GEN4 } { read(DSPSURF + plane) as usize } else { 0 };
    (start + pitch * height <= api::video_memory()).then_some(Panel { pipe, plane, width, height, pitch })
}

// パネル本来の解像度にする
fn enable() -> bool {
    let Some(Panel { pipe, plane, width, height, pitch }) = panel() else {
        return false;
    };
    let (width, height) = (width as u32 - 1, height as u32 - 1);
    write(PFIT_CONTROL, read(PFIT_CONTROL) & !ENABLE);
    write(PIPESRC + pipe, width << 16 | height);
    write(DSPSTRIDE + plane, pitch as u32);
    let addr = if unsafe { IS_GEN4 } {
        DSPSURF
    } else {
        write(DSPPOS + plane, 0);
        write(DSPSIZE + plane, height << 16 | width);
        DSPADDR
    };
    write(addr + plane, read(addr + plane)); // プレーンの設定は、画面のメモリの位置を書いたときにまとめて反映される
    true
}

// 液晶とバックライトの電源を切る。順番と間隔は GPU が守る
fn change_sleep(asleep: bool) {
    static mut WAS_ON: bool = false;
    let control = read(PP_CONTROL);
    if asleep {
        unsafe { WAS_ON = control & POWER_ON != 0 };
        write(PP_CONTROL, control & !POWER_ON);
    } else if unsafe { WAS_ON } {
        write(PP_CONTROL, control | POWER_ON);
    }
}

fn probe(pci: Pci) -> bool {
    let base = pci.bar0();
    if pci.read(0x10) & 1 != 0 || base == 0 {
        return false;
    }
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        return false;
    };
    unsafe {
        REGS = regs;
        IS_GEN4 = GEN4.contains(&pci.device_id());
    }
    if read(LVDS) & ENABLE == 0 {
        return false;
    }
    if let Some(panel) = panel() {
        api::register_panel(panel.width as u16, panel.height as u16, panel.pitch as u16, enable);
    }
    api::register_sleep(change_sleep);
    true
}
