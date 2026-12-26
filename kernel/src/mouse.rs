// マウス。i8042 の補助ポートに接続された PS/2 マウスと、USB マウス（hid.rs）の動きをまとめて扱う。
use crate::{
    desktop, graphics,
    io::{inb, outb}, lock,
    log, pic, process, timer, touchpad,
};
use ::touchpad::Phase;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const OUTPUT_FULL: u8 = 1;
const INPUT_FULL: u8 = 2;
const AUXILIARY: u8 = 0x20;
const QUEUE_SIZE: usize = 128;

#[derive(Clone, Copy)]
struct Packet {
    buttons: u8,
    dx: i32,   // 右が正
    dy: i32,   // 下が正
    wheel: i8, // 手前に回すと正
    scroll: (i32, i32), // トラックパッドのスクロール（論理画素）
    phase: Phase,
}

static mut ENABLED: bool = false;
static mut PACKET_SIZE: usize = 3; // ホイールがあれば 4
static mut PACKET: [u8; 4] = [0; 4];
static mut LENGTH: usize = 0;
static mut QUEUE: [Packet; QUEUE_SIZE] = [Packet {
    buttons: 0,
    dx: 0,
    dy: 0,
    wheel: 0,
    scroll: (0, 0),
    phase: Phase::Inertia,
}; QUEUE_SIZE];
static mut HEAD: usize = 0;
static mut TAIL: usize = 0;
static mut ARRIVED: bool = false; // USB マウスが動いた

// マウスごとの、押されているボタン。つながっていなければ None。先頭は PS/2
const SOURCES: usize = 16;
static mut HELD: [Option<u8>; SOURCES] = {
    let mut held = [None; SOURCES];
    held[0] = Some(0);
    held
};
static mut POSITION: Option<(usize, usize)> = None;
static mut SHOWN: Option<(usize, usize)> = None; // 画面にポインターを描いた位置
static mut BUTTONS: u8 = 0;
static mut LOCK: usize = 0; // ポインターを隠して、動いた量だけを受け取っているタスク。いなければ 0
static mut MOTION: (i32, i32) = (0, 0); // LOCK のタスクがまだ受け取っていない動き
static mut PRESSED: u8 = 0;             // 同じく、押されたボタン
static mut WHEEL: i32 = 0;              // 同じく、ホイールを回した量
static mut SCROLLED: i32 = 0;           // 1 目盛りに満たないスクロール
const NOTCH: i32 = 60; // ホイール 1 目盛りにするスクロールの量（論理画素）

// 状態の mask のビットが value になるまで待つ。ms ミリ秒たったらあきらめる
fn wait_status(mask: u8, value: u8, ms: u32) -> Option<u8> {
    for _ in 0..ms * 20 {
        let status = unsafe { inb(STATUS) };
        if status & mask == value {
            return Some(status);
        }
        timer::delay_us(50);
    }
    None
}

fn write(port: u16, byte: u8) -> Option<()> {
    wait_status(INPUT_FULL, 0, 100)?;
    unsafe { outb(port, byte) };
    Some(())
}

// マウスからの1バイト。ms ミリ秒待つ
fn read(ms: u32) -> Option<u8> {
    for _ in 0..8 {
        let status = wait_status(OUTPUT_FULL, OUTPUT_FULL, ms)?;
        let byte = unsafe { inb(DATA) };
        if status & AUXILIARY != 0 {
            return Some(byte);
        }
    }
    None
}

fn command(byte: u8) -> Option<()> {
    write(STATUS, 0xD4)?;
    write(DATA, byte)?;
    (read(200)? == 0xFA).then_some(())
}

// 標準の3バイトパケットに戻す。前の命令が引数を待ったままでも通るように繰り返す
fn reset() -> Option<()> {
    (0..3).find_map(|_| command(0xF6)).or_else(|| {
        // 電源を入れたときの状態からやり直す。自己診断が終わると、AA と ID が届く（1秒近くかかる機器がある）
        command(0xFF)?;
        (read(2000)? == 0xAA).then_some(())?;
        read(200)?;
        command(0xF6)
    })
}

// サンプリング周期を 200, 100, 80 の順に設定すると、ホイール付きのマウスは ID が 3 になり、
// 4バイト目でホイールの回転を送るようになる。
fn enable_wheel() -> Option<bool> {
    for rate in [200, 100, 80] {
        command(0xF3)?;
        command(rate)?;
    }
    command(0xF2)?;
    let wheel = read(200)? == 3;
    command(0xF3)?;
    command(200)?; // 1 秒に 200 回。100 回では 60fps の 1 コマに届く数がばらつく
    Some(wheel)
}

// コントローラの設定のビット
const KEYBOARD_IRQ: u8 = 0x01;
const MOUSE_IRQ: u8 = 0x02;
const KEYBOARD_OFF: u8 = 0x10;
const MOUSE_OFF: u8 = 0x20;

// キーボードとマウスを止めて、コントローラの設定を読む。
// 初期化の間に届くデータが命令の返事に混ざらないようにし、割り込みも出させない
fn prepare() -> Option<u8> {
    write(STATUS, 0xAD)?;
    write(STATUS, 0xA7)?;
    crate::keyboard::flush();
    write(STATUS, 0x20)?;
    wait_status(OUTPUT_FULL, OUTPUT_FULL, 100)?;
    let config = unsafe { inb(DATA) };
    write(STATUS, 0x60)?;
    write(DATA, config & !(KEYBOARD_IRQ | MOUSE_IRQ))?;
    Some(config)
}

// キーボードを動かす。mouse なら、マウスと IRQ12 も動かす。
// 止めたマウスからは何も届かないので、読まれないデータが残ってキーボードまで止まることがない
fn finish(config: u8, mouse: bool) -> Option<()> {
    let config = if mouse {
        (config | KEYBOARD_IRQ | MOUSE_IRQ) & !(KEYBOARD_OFF | MOUSE_OFF)
    } else {
        (config | KEYBOARD_IRQ | MOUSE_OFF) & !(MOUSE_IRQ | KEYBOARD_OFF)
    };
    write(STATUS, 0x60)?;
    write(DATA, config)?;
    write(STATUS, 0xAE)?;
    write(STATUS, if mouse { 0xA8 } else { 0xA7 })
}

fn setup() -> Result<(), &'static str> {
    write(STATUS, 0xA8).ok_or("port")?; // 補助ポートのクロックを有効にする
    reset().ok_or("reset")?;
    match enable_wheel() {
        Some(wheel) => unsafe { PACKET_SIZE = if wheel { 4 } else { 3 } },
        None => reset().ok_or("second reset")?,
    }
    Ok(())
}

// 失敗したら、どこで失敗したかを返す
fn enable() -> Result<(), &'static str> {
    let Some(config) = prepare() else {
        write(STATUS, 0xAE); // 止めたキーボードを戻す
        return Err("controller");
    };
    log::line(&[log::Part::Text(b"PS/2: config "), log::Part::Hex(config as u64)]);
    let result = setup().and_then(|()| {
        finish(config, true).ok_or("controller")?;
        command(0xF4).ok_or("start") // マウスからの送信を開始
    });
    if result.is_err() {
        finish(config, false);
        crate::keyboard::flush();
    }
    result
}

pub fn init() {
    let result = enable();
    unsafe { ENABLED = result.is_ok() };
    match result {
        Ok(()) => log::line(&[log::Part::Text(b"mouse: PS/2 ready, packet "), log::Part::Number(unsafe { PACKET_SIZE } as u64)]),
        Err(step) => log::line(&[log::Part::Text(b"mouse: PS/2 failed at "), log::Part::Text(step.as_bytes()), log::Part::Text(b", status "), log::Part::Hex(unsafe { inb(STATUS) } as u64)]),
    }
    restore_irq();
}

// VBE が PIC を設定し直したときにも呼ぶ。
pub fn restore_irq() {
    unsafe {
        LENGTH = 0;
        TAIL = HEAD;
        if ENABLED {
            pic::enable_mouse();
        }
    }
}

pub fn display_changed() {
    unsafe { (POSITION, SHOWN) = (None, None) };
    graphics::move_cursor(None);
}

#[unsafe(naked)]
pub extern "C" fn mouse_entry() {
    #[cfg(target_arch = "x86")]
    irq32!(handle_irq, 0);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "call {handler}",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        handler = sym handle_irq,
    )
}

extern "C" fn handle_irq() {
    lock::enter();
    let status = unsafe { inb(STATUS) };
    if status & (OUTPUT_FULL | AUXILIARY) == OUTPUT_FULL | AUXILIARY {
        let byte = unsafe { inb(DATA) };
        unsafe {
            if status & 0xC0 != 0 {
                LENGTH = 0;
            } else if LENGTH != 0 || byte & 8 != 0 {
                PACKET[LENGTH] = byte;
                LENGTH += 1;
                if LENGTH == PACKET_SIZE {
                    LENGTH = 0;
                    let [flags, dx, dy, wheel] = PACKET;
                    let wheel = if PACKET_SIZE == 4 { wheel as i8 } else { 0 };
                    let (dx, dy) = (delta(dx, flags & 0x10 != 0, flags & 0x40 != 0), -delta(dy, flags & 0x20 != 0, flags & 0x80 != 0));
                    enqueue(0, flags & 7, dx, dy, wheel, (0, 0), Phase::Inertia);
                }
            }
        }
    }
    pic::end_of_mouse_interrupt();
    if unsafe { LENGTH } == 0 && unsafe { TAIL != HEAD } {
        process::run_home();
    }
    lock::release();
}

// 割り込みを止めた状態で呼ぶ
fn enqueue(source: usize, buttons: u8, dx: i32, dy: i32, wheel: i8, scroll: (i32, i32), phase: Phase) {
    touchpad::mouse_used(source);
    unsafe {
        if let Some(held) = HELD[source].as_mut() {
            *held = buttons;
        }
        let buttons = (0..SOURCES).fold(0, |all, i| all | HELD[i].unwrap_or(0));
        let next = (HEAD + 1) % QUEUE_SIZE;
        if next == TAIL {
            TAIL = (TAIL + 1) % QUEUE_SIZE;
        }
        QUEUE[HEAD] = Packet { buttons, dx, dy, wheel, scroll, phase };
        HEAD = next;
    }
}

// USB マウスをつないだ。push に渡す番号を返す
pub fn connect() -> usize {
    lock::with(|| unsafe {
        let source = (1..SOURCES).find(|&i| HELD[i].is_none()).unwrap_or(SOURCES - 1);
        HELD[source] = Some(0);
        source
    })
}

pub fn disconnect(source: usize) {
    lock::with(|| unsafe {
        if HELD[source].is_some_and(|held| held != 0) {
            enqueue(source, 0, 0, 0, 0, (0, 0), Phase::Inertia);
            ARRIVED = true;
        }
        HELD[source] = None;
    })
}

// USB マウスが動いた。右・下・手前が正
pub fn push(source: usize, buttons: u8, dx: i32, dy: i32, wheel: i8) {
    lock::with(|| unsafe {
        enqueue(source, buttons, dx, dy, wheel, (0, 0), Phase::Inertia);
        ARRIVED = true;
    })
}

// トラックパッドでスクロールした（論理画素。右・下の中身を見る向きが正）
pub fn scroll(source: usize, buttons: u8, by: (i32, i32), phase: Phase) {
    lock::with(|| unsafe {
        enqueue(source, buttons, 0, 0, 0, by, phase);
        ARRIVED = true;
    })
}

// タイマー割り込みの最後に呼ぶ。USB マウスが動いていたら、すぐ処理する
pub fn tick() {
    touchpad::tick();
    if unsafe { core::mem::take(&mut *(&raw mut ARRIVED)) } {
        process::run_home();
    }
}

fn peek() -> Option<Packet> {
    unsafe { (TAIL != HEAD).then(|| QUEUE[TAIL]) }
}

fn pop() -> Option<Packet> {
    unsafe {
        if TAIL == HEAD {
            return None;
        }
        let packet = QUEUE[TAIL];
        TAIL = (TAIL + 1) % QUEUE_SIZE;
        Some(packet)
    }
}

// ポインターを隠し、動いた量とボタンを task だけに渡す。task は前面のアプリ
pub fn lock(task: usize) {
    desktop::clear_clicks(); // 押しかけの操作と、前の固定を終わらせる
    unsafe { (LOCK, MOTION, PRESSED, WHEEL, SCROLLED, SHOWN) = (task, (0, 0), 0, 0, 0, None) };
    graphics::move_cursor(None);
}

pub fn unlock() {
    if unsafe { core::mem::take(&mut *(&raw mut LOCK)) } != 0 {
        unsafe { SHOWN = POSITION };
        graphics::move_cursor(unsafe { POSITION });
    }
}

pub fn is_locked() -> bool {
    unsafe { LOCK != 0 }
}

pub fn locked(task: usize) -> bool {
    task != 0 && unsafe { LOCK } == task
}

// 前に呼んでから動いた量（右と下が正）、押されているボタン、その間に押されたボタン、ホイールを回した量（手前が正）
pub fn take_motion() -> ((i32, i32), u8, u8, i32) {
    unsafe { (core::mem::take(&mut *(&raw mut MOTION)), BUTTONS, core::mem::take(&mut *(&raw mut PRESSED)), core::mem::take(&mut *(&raw mut WHEEL))) }
}

fn delta(value: u8, negative: bool, overflow: bool) -> i32 {
    if overflow {
        return if negative { -256 } else { 255 };
    }
    value as i32 - if negative { 256 } else { 0 }
}

// スリープ中に届いた動きを捨てる。その中で新しくボタンが押されていたら true
pub fn pressed() -> bool {
    let mut pressed = false;
    while let Some(packet) = pop() {
        let buttons = packet.buttons & (desktop::LEFT | desktop::RIGHT);
        pressed |= buttons & !unsafe { BUTTONS } != 0;
        unsafe { BUTTONS = buttons };
    }
    pressed
}

// ホームのタスクから処理する。ランチャーをクリックしたらディスクへアクセスすることがある。
pub fn poll() {
    let mut scrolled = ((0, 0), Phase::Inertia); // まだ伝えていないスクロール
    for _ in 0..QUEUE_SIZE {
        let Some(Packet { buttons, dx, dy, wheel, scroll, phase }) = pop() else {
            return;
        };
        let buttons = buttons & (desktop::LEFT | desktop::RIGHT);
        if unsafe { LOCK } != 0 {
            process::wake(unsafe { LOCK });
            unsafe {
                MOTION = (MOTION.0.saturating_add(dx), MOTION.1.saturating_add(dy));
                PRESSED |= buttons & !BUTTONS;
                BUTTONS = buttons;
                SCROLLED += scroll.1;
                WHEEL = WHEEL.saturating_add(wheel as i32 + SCROLLED / NOTCH);
                SCROLLED %= NOTCH;
            }
            continue;
        }
        let (x, y) = unsafe { POSITION }
            .unwrap_or((graphics::pixel_width() / 2, graphics::pixel_height() / 2));
        let x = x
            .saturating_add_signed(dx as isize)
            .min(graphics::pixel_width() - 1);
        let y = y
            .saturating_add_signed(dy as isize)
            .min(graphics::pixel_height() - 1);
        let before = unsafe { BUTTONS };
        unsafe { (POSITION, BUTTONS) = (Some((x, y)), buttons) };
        if scroll != (0, 0) {
            let (by, first) = scrolled;
            scrolled = ((by.0 + scroll.0, by.1 + scroll.1), if by == (0, 0) { phase } else { first });
        }
        // 溜まった動きは、ボタンが変わらない間は最後の位置だけを描く
        let same = |next: Packet| next.buttons & (desktop::LEFT | desktop::RIGHT) == buttons && (scrolled.0 == (0, 0) || next.scroll == (0, 0) || desktop::same_scroll(scrolled.1, next.phase));
        if buttons == before && wheel == 0 && peek().is_some_and(same) {
            continue;
        }
        let position = Some((x, y));
        let moved = unsafe { SHOWN } != position;
        if moved {
            graphics::move_cursor(position);
            unsafe { SHOWN = position };
        }
        if moved || scroll == (0, 0) || buttons != before {
            desktop::pointer(x, y, buttons, before, wheel);
        }
        let (by, phase) = core::mem::take(&mut scrolled);
        if by != (0, 0) {
            desktop::scroll(x, y, by, phase);
        }
    }
}
