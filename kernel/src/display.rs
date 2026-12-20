// 画面の設定（解像度と倍率）。USB メモリの system/config/display.ini に書かれたとおりにする
//
//   width=1280
//   height=800
//   scale=150
use crate::{config, fat32::Fat32, fontdata, graphics, keyboard, mouse, paging, pic, process, system_ui, timer};

const CONFIG: &[u8] = b"system/config/display.ini";

// stage2 が控えた、選べるモードの一覧（stage2.asm の mode_count / mode_table と同じ場所）
const MODE_COUNT: *const u16 = 0x9400 as *const u16;
const MODE_TABLE: *const Mode = 0x9404 as *const Mode;
const MAX_MODES: usize = 64;
const VIDEO_MEMORY: *const u16 = 0x9112 as *const u16; // 画面に使えるメモリの大きさ（64KB 単位。stage2.asm の vbe_info + 0x12）

// モード番号がこれなら、BIOS ではなくドライバが切り替える（VBE にはない番号）
const PANEL: u16 = 0xFFFF;
const QEMU_NATIVE: u16 = 0xFFFE; // dev.sh で起動した QEMU のネイティブモード
static mut ENABLE_PANEL: Option<extern "C" fn() -> bool> = None;

// stage2 の change_mode の入口。BIOS を呼んで、画面のモードを切り替える
const CHANGE_MODE: usize = 0x8004;
const VBE_OK: u64 = 0x004F;

// 選べる倍率（%）
const SCALES: [usize; 3] = [100, 150, 200];

// 拡大するのは、アプリから見た画面がこの大きさ以上になるときだけ
const MIN_WIDTH: usize = 640;
const MIN_HEIGHT: usize = 400;

// stage2.asm の mode_table の1行と同じ並び
#[derive(Clone, Copy)]
#[repr(C)]
struct Mode {
    number: u16, // VBE のモード番号
    width: u16,
    height: u16,
    pitch: u16,
    vram: u32,
}

fn modes() -> &'static [Mode] {
    unsafe { core::slice::from_raw_parts(MODE_TABLE, (*MODE_COUNT as usize).min(MAX_MODES)) }
}

pub fn video_memory() -> usize {
    unsafe { *VIDEO_MEMORY as usize * 0x1_0000 }
}

// BIOS のモードにない、パネル本来の解像度を選べるようにする（ドライバの intel_panel が呼ぶ）
pub fn register_panel(width: u16, height: u16, pitch: u16, enable: extern "C" fn() -> bool) {
    let count = modes().len();
    if count == MAX_MODES || modes().iter().any(|mode| (mode.width, mode.height) == (width, height)) {
        return;
    }
    unsafe {
        (MODE_TABLE as *mut Mode).add(count).write(Mode { number: PANEL, width, height, pitch, vram: graphics::vram_phys() as u32 });
        *(MODE_COUNT as *mut u16) = count as u16 + 1;
        ENABLE_PANEL = Some(enable);
    }
}

// 選べる解像度（幅, 高さ）
pub fn resolutions() -> impl Iterator<Item = (u16, u16)> {
    let modes = modes();
    modes
        .iter()
        .enumerate()
        .filter(move |&(i, mode)| !modes[..i].iter().any(|m| (m.width, m.height) == (mode.width, mode.height))) // 同じ解像度は1回だけ
        .map(|(_, mode)| (mode.width, mode.height))
}

// display.ini を読んで、そのとおりの画面にする。ファイルがなかったり、選べない解像度だったりしたら None。
// ディスクを読むので、割り込みを受け付けている状態で呼ぶ
pub fn apply(fs: &Fat32) -> Option<()> {
    apply_settings(fs, false)
}

pub fn apply_at_boot(fs: &Fat32) {
    if apply_settings(fs, true).is_none() {
        fontdata::load(fs, graphics::scale());
    }
}

fn apply_settings(fs: &Fat32, at_boot: bool) -> Option<()> {
    let mut text = [0; 256];
    let text = config::read(fs, CONFIG, &mut text)?;
    let native_mode = modes().iter().find(|mode| mode.number == QEMU_NATIVE);
    let mode = match (at_boot, native_mode) {
        (true, Some(mode)) => *mode,
        _ => {
            let (width, height) = (config::number(text, b"width")?, config::number(text, b"height")?);
            *modes().iter().find(|mode| (mode.width as usize, mode.height as usize) == (width, height))?
        }
    };
    let (width, height) = (mode.width as usize, mode.height as usize);
    let scale = config::number(text, b"scale").or_else(|| (config::number(text, b"hidpi") == Some(1)).then_some(200)); // hidpi=1 は前の書き方
    let scale = scale
        .filter(|scale| SCALES.contains(scale) && width * 100 / scale >= MIN_WIDTH && height * 100 / scale >= MIN_HEIGHT)
        .unwrap_or(100);
    fontdata::load(fs, scale); // 切り替えたらすぐ字を描けるように、先に読んでおく

    if at_boot {
        system_ui::blank_boot();
    }
    // 切り替えの途中の画面を、他のタスクや割り込みに触らせない
    let flags = crate::io::save_and_disable_interrupts();
    let done = switch(mode, scale);
    if flags & (1 << 9) != 0 {
        unsafe { core::arch::asm!("sti") };
    }
    done
}

// 割り込みを止めた状態で呼ぶ
fn switch(mode: Mode, scale: usize) -> Option<()> {
    let new_mode = (mode.width as usize, mode.height as usize) != (graphics::pixel_width(), graphics::pixel_height());
    if !new_mode && scale == graphics::scale() {
        return Some(());
    }
    if !process::screens_fit(graphics::app_size(mode.width as usize, mode.height as usize, scale)) {
        return None;
    }
    let old_pages = process::frame_pages();
    process::answer_confirmation(false);
    process::drop_frames();
    mouse::display_changed();
    if new_mode && mode.number == PANEL {
        if !unsafe { ENABLE_PANEL }.is_some_and(|enable| enable()) {
            return None;
        }
        graphics::set_mode(graphics::vram_phys() as u32, mode.pitch, mode.width, mode.height); // 画面のメモリの位置は変わらない
        paging::map_vram();
    } else if new_mode {
        let change_mode: extern "C" fn(u64) -> u64 = unsafe { core::mem::transmute(CHANGE_MODE) };
        let result = change_mode(mode.number as u64);
        // change_mode が BIOS 用に変えた割り込みとタイマーを、カーネルの設定に戻す
        pic::init();
        timer::init();
        keyboard::flush();
        mouse::restore_irq();
        if result != VBE_OK {
            return None;
        }
        graphics::set_mode(mode.vram, mode.pitch, mode.width, mode.height);
        paging::map_vram();
    }
    graphics::set_scale(scale);
    crate::start_menu::discard(); // 重ねた表示は、画面を変えると捨てられる
    crate::app_menu::forget();
    process::reset_screens(old_pages);
    Some(())
}
