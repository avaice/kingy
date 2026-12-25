// インストーラー（feature installer でビルドしたカーネル）。USB メモリから起動して、Kingy を SATA のディスクにインストールする
//   アプリは動かさない。ディスクを書き換える処理は、このビルドにだけある
//   画面: はじめ → インストール先の選択 → インストール方法 →（何かを消すなら確認）→ インストール中 → 完了か失敗
mod layout;

use crate::ahci::{self, Ahci};
use crate::fat32::{self, Fat32};
use crate::keyboard::{self, Key, Keyboard};
use crate::language::{self, Language};
use crate::remote_update::{INSTALL_FLAG_LBA, SECTOR};
use crate::{desktop, disk, display, font, graphics, log, mouse, pci, power, process, timer, usb_mouse};
use graphics::{color, Rect};
use layout::{DiskMap, Kind, Layout, Part, Step};

const MAX_DISKS: usize = 4;

// ウィンドウの大きさと並び（論理座標）
const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const TITLE: usize = 40;
const PAD: usize = 24;
const HEADING: usize = 44; // 見出しから中身までの高さ
const BUTTON_H: usize = 30;
const ROW_H: usize = 54;
const ROW_GAP: usize = 6;
const OPTION_PAD: usize = 12; // 選択肢の枠の上下の余白
const BAR_GAP: usize = 8; // 文字とバーの間
const BAR_H: usize = 22;
const OPTION_H: usize = option_height(2);
const SMALL_LINE: usize = 22;
const SCROLL_W: usize = 84; // 選択肢の一覧をめくるボタンの幅

const TITLE_BAR: u32 = 0x1F4E8C;
const BORDER: u32 = 0xA0A0A0;
const FACE: u32 = 0xE8E8E8;
const ACCENT: u32 = 0x3A6EA5;
const SELECTED: u32 = 0xDCE8F6;
const DISABLED: u32 = 0xF4F4F4;
const TRACK: u32 = 0xD8D8D8;
const LOG_BACKGROUND: u32 = 0xF4F4F4;
const UNUSED: u32 = 0xF0F0F0;
const WHITE: u32 = 0xFFFFFF;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Welcome,
    Target,
    Method,
    Confirm,
    Installing,
    Done,
    Failed,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Quit,
    ChooseDisk,
    ChooseMethod,
    Back,
    Install,
    Overwrite, // 消してよいと確かめた
    Restart,
    Scroll(bool), // 選択肢の一覧をめくる。true なら次へ
}

// インストール方法の選択肢
#[derive(Clone, Copy, PartialEq)]
enum Method {
    Free,           // 未割り当て領域に足す
    Replace(usize), // パーティション（DiskMap の parts の番号）に上書きする
    Erase,          // ディスク全体を使う
}

const MAX_METHODS: usize = layout::MAX_PARTS + 2;
const METHODS_SHOWN: usize = 3; // 一度に見せる選択肢の数
const QUIET: u64 = 500; // ページを替えてから、クリックを受け付けるまで（ms）。ダブルクリックで次のボタンまで押さないように

struct Ui {
    page: Page,
    focus: usize,                 // ボタンの番号
    targets: [usize; MAX_DISKS],  // 入れられるディスク（DISKS の番号）
    count: usize,
    selected: usize,              // targets の番号
    method: Option<Method>,
    entry: bool,                  // 再起動のあと、USB メモリのローダーが起動項目を登録する
    first: usize,                 // 見せている選択肢の先頭（METHODS_SHOWN の倍数）
    need: u64,                    // 入れるのに要るセクタ数
    error: &'static [u8],
}

enum Input {
    Key(Key),
    Click(usize, usize),
}

static mut DISKS: [Option<Ahci>; MAX_DISKS] = [const { None }; MAX_DISKS];
static mut MAPS: [Option<DiskMap>; MAX_DISKS] = [None; MAX_DISKS]; // GPT の中身
static mut BLANK: [bool; MAX_DISKS] = [false; MAX_DISKS]; // GPT も MBR のパーティションもない
static mut CLICK: Option<(usize, usize)> = None; // 左ボタンを押した場所
static mut SHOWN: u64 = 0; // ページを替えた時刻
static mut LOG_COPY: [u8; 16384] = [0; 16384];

fn disks() -> &'static mut [Option<Ahci>; MAX_DISKS] {
    unsafe { &mut *(&raw mut DISKS) }
}

fn map(disk: usize) -> Option<&'static DiskMap> {
    unsafe { (*(&raw const MAPS))[disk].as_ref() }
}

fn text(en: &'static str, ja: &'static str) -> &'static [u8] {
    language::text(en.as_bytes(), ja.as_bytes())
}

fn japanese() -> bool {
    language::current() == Language::Japanese
}

pub fn run() -> ! {
    crate::system_ui::boot_status(b"Looking for the boot disk");
    let usb = disk::init().ok().and_then(|()| fat32::mount(0));
    // 次はカーネルで起動するように、印を消す
    let cleared = with_disk(|| disk::write(INSTALL_FLAG_LBA, &[0; SECTOR]).and_then(|()| disk::sync()));
    if cleared.is_none() {
        log::line(&[log::Part::Text(b"installer: cannot clear the flag")]);
    }
    if let Some(usb) = usb.as_ref() {
        display::load_fonts(usb);
        load_language(usb);
    }
    find_disks();
    let mut ui = Ui { page: Page::Welcome, focus: 1, targets: [0; MAX_DISKS], count: 0, selected: 0, method: None, entry: false, first: 0, need: 0, error: b"" };
    if let Some(usb) = usb.as_ref() {
        ui.need = layout::needed_sectors(usb);
        for (disk, ahci) in disks().iter().enumerate() {
            if ahci.as_ref().is_some_and(|ahci| layout::fits(erase_layout(), ahci.sectors, ui.need)) {
                ui.targets[ui.count] = disk;
                ui.count += 1;
            }
        }
    }

    crate::system_ui::finish_boot(); // 起動画面の演出を止める
    draw(&ui);
    log::line(&[log::Part::Text(b"installer: ready")]);
    let mut keyboard = Keyboard::new();
    loop {
        let Some(input) = next_input(&mut keyboard) else { continue };
        let action = match input {
            Input::Click(x, y) => click(&mut ui, x, y),
            Input::Key(key) => key_action(&mut ui, key),
        };
        let Some(action) = action else { continue };
        match action {
            Action::Quit | Action::Restart => power::restart(),
            Action::ChooseDisk => show(&mut ui, Page::Target),
            Action::ChooseMethod => {
                ui.method = methods(&ui).into_iter().flatten().find(|&m| preselected(&ui, m) && layout_for(&ui, m).is_ok());
                show_selected(&mut ui);
                show(&mut ui, Page::Method);
            }
            Action::Back => {
                let previous = match ui.page {
                    Page::Confirm => Page::Method,
                    Page::Method => Page::Target,
                    _ => Page::Welcome,
                };
                show(&mut ui, previous);
            }
            Action::Scroll(next) => {
                ui.first = if next { ui.first + METHODS_SHOWN } else { ui.first - METHODS_SHOWN };
                draw(&ui);
            }
            Action::Install if ui.method != Some(Method::Free) => show(&mut ui, Page::Confirm),
            Action::Install | Action::Overwrite => {
                let disk = ui.targets[ui.selected];
                let (Some(usb), Some(Ok(layout))) = (usb.as_ref(), ui.method.map(|method| layout_for(&ui, method))) else { continue };
                show(&mut ui, Page::Installing);
                let result = install(usb, disk, layout);
                ui.entry = layout.needs_entry();
                discard_input();
                keyboard = Keyboard::new();
                match result {
                    Ok(()) => show(&mut ui, Page::Done),
                    Err(reason) => {
                        ui.error = reason;
                        show(&mut ui, Page::Failed);
                    }
                }
            }
        }
    }
}

// はじめから選んでおいてよい方法か（ほかのデータを消すものは、選んでもらう）
fn preselected(ui: &Ui, method: Method) -> bool {
    match method {
        Method::Free => true,
        Method::Replace(i) => map(ui.targets[ui.selected]).and_then(|map| map.parts[i]).is_some_and(|part| part.kind == Kind::Kingy),
        Method::Erase => false,
    }
}

// ページを替えて描く。押せる最後のボタン（先へ進む方。確認では戻る方）を選んでおく
fn show(ui: &mut Ui, page: Page) {
    ui.page = page;
    ui.focus = default_focus(ui);
    draw(ui);
    unsafe { SHOWN = timer::ticks() };
}

// 選んだ方法が見えるところまで、選択肢の一覧をめくる
fn show_selected(ui: &mut Ui) {
    let at = methods(ui).into_iter().position(|m| m.is_some() && m == ui.method).unwrap_or(0);
    ui.first = at / METHODS_SHOWN * METHODS_SHOWN;
}

fn default_focus(ui: &Ui) -> usize {
    if ui.page == Page::Confirm {
        return 0;
    }
    let actions = actions(ui.page);
    (0..actions.len()).rev().find(|&i| enabled(ui, actions[i])).unwrap_or(0)
}

fn click(ui: &mut Ui, x: usize, y: usize) -> Option<Action> {
    if ui.page == Page::Target {
        if let Some(row) = (0..ui.count).find(|&i| row_rect(i).contains(x, y)) {
            ui.selected = row;
            draw(ui);
        }
    }
    if ui.page == Page::Method {
        if let Some((next, _)) = scroll_buttons(ui).into_iter().flatten().find(|(_, area)| area.contains(x, y)) {
            return Some(Action::Scroll(next));
        }
        if let Some(method) = shown_methods(ui).enumerate().find(|&(i, m)| option_rect(ui, i).contains(x, y) && layout_for(ui, m).is_ok()).map(|(_, m)| m) {
            choose_method(ui, method);
        }
    }
    buttons(ui).into_iter().flatten().find(|&(action, area)| area.contains(x, y) && enabled(ui, action)).map(|(action, _)| action)
}

fn choose_method(ui: &mut Ui, method: Method) {
    ui.method = Some(method);
    show_selected(ui);
    ui.focus = default_focus(ui);
    draw(ui);
}

// キーで選ぶものを動かす。ボタンを押したことになれば、その動作を返す
fn key_action(ui: &mut Ui, key: Key) -> Option<Action> {
    let actions = actions(ui.page);
    let count = actions.len();
    match key {
        Key::Enter => return actions.get(ui.focus).copied().filter(|&action| enabled(ui, action)),
        Key::Escape if matches!(ui.page, Page::Target | Page::Method | Page::Confirm) => return Some(Action::Back),
        Key::Left | Key::BackTab | Key::Right | Key::Tab if count > 0 => {
            let forward = matches!(key, Key::Right | Key::Tab);
            for _ in 0..count {
                ui.focus = if forward { (ui.focus + 1) % count } else { (ui.focus + count - 1) % count };
                if enabled(ui, actions[ui.focus]) {
                    break;
                }
            }
        }
        Key::Up if ui.page == Page::Target => ui.selected = ui.selected.saturating_sub(1),
        Key::Down if ui.page == Page::Target => ui.selected = (ui.selected + 1).min(ui.count.saturating_sub(1)),
        Key::Up | Key::Down if ui.page == Page::Method => {
            let mut order = methods(ui);
            if key == Key::Up {
                order.reverse();
            }
            let order = order.into_iter().flatten();
            let after = ui.method.and_then(|now| order.clone().position(|m| m == now)).map_or(0, |at| at + 1);
            if let Some(method) = order.skip(after).find(|&m| layout_for(ui, m).is_ok()) {
                choose_method(ui, method);
            }
            return None;
        }
        _ => return None,
    }
    draw(ui);
    None
}

fn actions(page: Page) -> &'static [Action] {
    match page {
        Page::Welcome => &[Action::Quit, Action::ChooseDisk],
        Page::Target => &[Action::Back, Action::ChooseMethod],
        Page::Method => &[Action::Back, Action::Install],
        Page::Confirm => &[Action::Back, Action::Overwrite],
        Page::Installing => &[],
        Page::Done | Page::Failed => &[Action::Restart],
    }
}

fn enabled(ui: &Ui, action: Action) -> bool {
    match action {
        Action::ChooseMethod => ui.count > 0,
        Action::Install => ui.method.is_some(),
        _ => true,
    }
}

fn label(action: Action) -> &'static [u8] {
    match action {
        Action::Quit => text("Quit", "終了"),
        Action::ChooseDisk => text("Choose a disk", "インストール先の選択"),
        Action::ChooseMethod => text("Choose how to install", "インストール方法の選択"),
        Action::Back => text("Back", "戻る"),
        Action::Install => text("Install", "インストール開始"),
        Action::Overwrite => text("Erase and install", "消去してインストール"),
        Action::Restart => text("Restart", "再起動"),
        Action::Scroll(_) => b"",
    }
}

// ディスク全体を使うときの並び。UEFI なら GPT、BIOS なら USB メモリと同じ並び
fn erase_layout() -> Layout {
    if disk::uefi() { Layout::Erase } else { Layout::Bios }
}

// 選んだディスクの入れ方の選択肢（上から順に）。
// 未割り当て領域は、使えるときか、上書きできるパーティションがないとき（使えない理由を見せる）に出す
fn methods(ui: &Ui) -> [Option<Method>; MAX_METHODS] {
    let mut out = [None; MAX_METHODS];
    let mut count = 0;
    let parts = map(ui.targets[ui.selected]).map_or(&[][..], |map| &map.parts[..]);
    // 上書きできるのは、前に入れた Kingy と、basic data のパーティション。Kingy を先に、あとは大きい順
    let mut candidates = [None; layout::MAX_PARTS];
    let mut found = 0;
    if disk::uefi() {
        for kind in [Kind::Kingy, Kind::Data] {
            let first = found;
            for (i, part) in parts.iter().enumerate() {
                if part.is_some_and(|part| part.kind == kind) {
                    candidates[found] = Some(i);
                    found += 1;
                }
            }
            let size = |i: usize| parts[i].map_or(0, |part| part.sectors());
            candidates[first..found].sort_unstable_by_key(|c| c.map_or(0, |i| u64::MAX - size(i)));
        }
    }
    let free = layout_for(ui, Method::Free).is_ok() || found == 0;
    if free {
        out[count] = Some(Method::Free);
        count += 1;
    }
    for &i in candidates.iter().flatten() {
        out[count] = Some(Method::Replace(i));
        count += 1;
    }
    out[count] = Some(Method::Erase);
    out
}

// 今見せている選択肢
fn shown_methods(ui: &Ui) -> impl Iterator<Item = Method> + use<> {
    methods(ui).into_iter().flatten().skip(ui.first).take(METHODS_SHOWN)
}

// 選択肢の一覧をめくるボタン（次へか, 場所）。めくれる向きだけ
fn scroll_buttons(ui: &Ui) -> [Option<(bool, Rect)>; 2] {
    let (x, y) = body();
    let count = methods(ui).into_iter().flatten().count();
    let right = x + content_width();
    [
        (ui.first > 0).then(|| (false, Rect::new(right - 2 * SCROLL_W - 6, y - 6, SCROLL_W, 28))),
        (ui.first + METHODS_SHOWN < count).then(|| (true, Rect::new(right - SCROLL_W, y - 6, SCROLL_W, 28))),
    ]
}

// 選んだディスクに、method で入れるときの並び。使えなければ、その理由
fn layout_for(ui: &Ui, method: Method) -> Result<Layout, &'static [u8]> {
    let disk = ui.targets[ui.selected];
    let total = disks()[disk].as_ref().map_or(0, |ahci| ahci.sectors);
    match method {
        Method::Erase => Ok(erase_layout()),
        _ if !disk::uefi() => Err(text("Available only when started with UEFI", "UEFI で起動したときだけ使えます")),
        Method::Free => {
            let Some((start, sectors)) = map(disk).and_then(|map| map.free) else {
                return Err(text("No unallocated space", "未割り当て領域がありません"));
            };
            let free = Layout::Free { start, sectors };
            if !layout::fits(free, total, ui.need) {
                return Err(text("Not enough unallocated space", "未割り当て領域が足りません"));
            }
            Ok(free)
        }
        Method::Replace(i) => {
            let part = map(disk).and_then(|map| map.parts[i]).ok_or(b"no partition".as_slice())?;
            let replace = Layout::Replace { entry: part.entry, start: part.start, sectors: part.sectors() };
            if !layout::fits(replace, total, ui.need) {
                return Err(text("The partition is too small", "パーティションが小さすぎます"));
            }
            Ok(replace)
        }
    }
}

// シェルの代わりに、言語の設定（system/config/language.ini の language=en か ja）を読む
fn load_language(usb: &Fat32) {
    let mut buf = [0u8; 256];
    let Some(len) = usb.open(b"system/config/language.ini").and_then(|entry| usb.read_file(&entry, &mut buf)) else { return };
    for line in buf[..len].split(|&c| c == b'\n') {
        if let Some(value) = line.trim_ascii().strip_prefix(b"language=") {
            language::set(if value.trim_ascii() == b"ja" { 1 } else { 0 });
        }
    }
}

// 起動したディスクを借りて f を動かす（USB の入力を調べる仕事と重ならないように）
fn with_disk<T>(f: impl FnOnce() -> T) -> T {
    unsafe { core::arch::asm!("cli") };
    let result = disk::locked(f);
    unsafe { core::arch::asm!("sti") };
    result
}

// キーかクリックを1つ受け取る。なければ、USB の機器を探す仕事に順番を譲る
fn next_input(keyboard: &mut Keyboard) -> Option<Input> {
    unsafe { core::arch::asm!("cli") };
    usb_mouse::poll();
    mouse::poll();
    let click = unsafe { (*(&raw mut CLICK)).take() };
    let code = if click.is_none() { keyboard::pop() } else { None };
    if click.is_none() && code.is_none() {
        process::idle();
    }
    unsafe { core::arch::asm!("sti") };
    match click {
        Some((x, y)) => Some(Input::Click(x, y)),
        None => keyboard.process(code?).map(Input::Key),
    }
}

// 溜まっているキーとクリックを捨てる
fn discard_input() {
    unsafe { core::arch::asm!("cli") };
    mouse::poll();
    unsafe { CLICK = None };
    keyboard::clear();
    unsafe { core::arch::asm!("sti") };
}

// マウスが動くたびに mouse.rs から呼ばれる（デスクトップの代わり）
pub fn pointer(px: usize, py: usize, buttons: u8, before: u8) {
    if buttons & desktop::LEFT != 0 && before & desktop::LEFT == 0 && timer::ticks() >= unsafe { SHOWN } + QUIET {
        unsafe { CLICK = Some((graphics::logical(px), graphics::logical(py))) };
    }
}

// 起動したディスクとは別のコントローラにある SATA のディスクを開いて、中身を読む
fn find_disks() {
    let boot = disk::controller_pci();
    let mut count = 0;
    pci::find(ahci::PCI_CLASS, |pci| {
        if Some(pci) != boot {
            ahci::open_ports(pci, |mut ahci| {
                log::line(&[log::Part::Text(b"installer: disk on port "), log::Part::Number(ahci.index as u64), log::Part::Text(b" sectors "), log::Part::Number(ahci.sectors)]);
                let sectors = ahci.sectors;
                let map = layout::scan(&mut |lba, buf| ahci.read(lba, buf).ok(), sectors);
                let mut mbr = [0u8; SECTOR];
                let blank = map.is_none() && ahci.read(0, &mut mbr).is_ok() && (mbr[510..] != [0x55, 0xAA] || (0..4).all(|i| mbr[0x1BE + i * 16 + 4] == 0));
                unsafe {
                    (*(&raw mut MAPS))[count] = map;
                    (*(&raw mut BLANK))[count] = blank;
                }
                disks()[count] = Some(ahci);
                count += 1;
                count < MAX_DISKS
            });
        }
        (count == MAX_DISKS).then_some(())
    });
}

fn install(usb: &Fat32, disk: usize, layout: Layout) -> Result<(), &'static [u8]> {
    let Some(ahci) = disks()[disk].take() else { return Err(b"disk not found") };
    let sectors = ahci.sectors;
    disk::set_target(Some(ahci));
    log::line(&[log::Part::Text(b"installer: writing")]);
    let mut last = None;
    let result = with_disk(|| {
        layout::install(usb, layout, sectors, &mut |step, done, total| {
            draw_progress(step, done, total, last != Some(step));
            last = Some(step);
        })
    });
    disks()[disk] = disk::set_target(None);
    match result {
        Ok(()) => {
            log::line(&[log::Part::Text(b"installer: done")]);
            Ok(())
        }
        Err(reason) => {
            let reason = disk::error().unwrap_or(reason);
            let step = last.map_or(b"start".as_slice(), Step::name);
            log::line(&[log::Part::Text(b"installer: failed at "), log::Part::Text(step), log::Part::Text(b": "), log::Part::Text(reason)]);
            Err(reason)
        }
    }
}

// ディスクの中身の説明

fn kind_name(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Efi => b"EFI",
        Kind::Mac => b"macOS",
        Kind::Windows => b"Windows",
        Kind::Linux => b"Linux",
        Kind::Kingy => b"Kingy",
        Kind::Data | Kind::Other => b"",
    }
}

// 入っている OS の名前（「・」でつなぐ）
fn os_names(disk: usize, out: &mut Text) {
    let Some(map) = map(disk) else { return };
    let start = out.len;
    for kind in [Kind::Mac, Kind::Windows, Kind::Linux, Kind::Kingy] {
        if map.has(kind) {
            if out.len > start {
                out.push("・".as_bytes());
            }
            out.push(kind_name(kind));
        }
    }
}

// 大きさを「251 GB」「1.6 GB」「412 MB」の形で書く
fn size(sectors: u64, out: &mut Text) {
    let bytes = sectors * SECTOR as u64;
    if bytes >= 10_000_000_000 {
        out.number(bytes / 1_000_000_000);
        out.push(b" GB");
    } else if bytes >= 1_000_000_000 {
        let tenths = bytes / 100_000_000;
        out.number(tenths / 10);
        out.push(b".");
        out.number(tenths % 10);
        out.push(b" GB");
    } else {
        out.number(bytes / 1_000_000);
        out.push(b" MB");
    }
}

// 一覧の 2 行目: 入っている OS と、上書きできるパーティションと、未割り当て領域
fn summary(disk: usize, out: &mut Text) {
    os_names(disk, out);
    for part in map(disk).iter().flat_map(|map| map.parts.iter().flatten()).filter(|part| part.kind == Kind::Data) {
        if out.len > 0 {
            out.push(b"  ");
        }
        out.push(part.name());
        out.push(b" ");
        size(part.sectors(), out);
    }
    let free = map(disk).and_then(|map| map.free).map_or(0, |(_, sectors)| sectors);
    if free * SECTOR as u64 >= 1_000_000_000 {
        if out.len > 0 {
            out.push(b"  ");
        }
        out.push(text("Unallocated ", "未割り当て領域 "));
        size(free, out);
    }
    if out.len == 0 {
        let blank = unsafe { (*(&raw const BLANK))[disk] } || map(disk).is_some_and(|map| map.parts.iter().all(Option::is_none));
        out.push(if blank { text("Empty disk", "空のディスク") } else { text("Has other partitions", "ほかのパーティションがあります") });
    }
}

fn disk_name(index: usize, disk: usize, out: &mut Text) {
    out.push(text("Disk ", "ディスク "));
    out.number(index as u64 + 1);
    out.push(b": ");
    if let Some(ahci) = disks()[disk].as_ref() {
        out.push(model(ahci));
    }
}

// 画面

fn window() -> Rect {
    let (width, height) = (WIDTH.min(graphics::width()), HEIGHT.min(graphics::height()));
    Rect::new((graphics::width() - width) / 2, (graphics::height() - height) / 2, width, height)
}

// 中身の左上
fn body() -> (usize, usize) {
    let window = window();
    (window.x + PAD, window.y + TITLE + PAD + HEADING)
}

fn content_width() -> usize {
    window().w - 2 * PAD
}

fn row_rect(i: usize) -> Rect {
    let (x, y) = body();
    Rect::new(x, y + i * (ROW_H + ROW_GAP), content_width(), ROW_H)
}

// 文字が lines 行ある選択肢の枠の高さ（文字の高さは 16）
const fn option_height(lines: usize) -> usize {
    OPTION_PAD + (lines - 1) * SMALL_LINE + 16 + BAR_GAP + BAR_H + OPTION_PAD
}

// index 番目の選択肢の枠（上にディスクの名前の行がある）。説明の行がなければ低い
fn option_rect(ui: &Ui, index: usize) -> Rect {
    let (x, y) = body();
    let height = |method: Method| option_height(if option_text(ui, method).1.len > 0 { 2 } else { 1 });
    let above: usize = shown_methods(ui).take(index).map(|m| height(m) + 4).sum();
    let method = shown_methods(ui).nth(index).unwrap_or(Method::Erase);
    Rect::new(x, y + 32 + above, content_width(), height(method))
}

fn small_width(text: &[u8]) -> usize {
    font::fit(text, text.len(), usize::MAX, true).1
}

// 右下から並べたボタン
fn buttons(ui: &Ui) -> [Option<(Action, Rect)>; 2] {
    let window = window();
    let mut out = [None; 2];
    let mut right = window.right() - PAD;
    let y = window.bottom() - PAD - BUTTON_H;
    for (i, &action) in actions(ui.page).iter().enumerate().rev() {
        let width = (small_width(label(action)) + 40).max(112);
        out[i] = Some((action, Rect::new(right - width, y, width, BUTTON_H)));
        right -= width + 10;
    }
    out
}

fn border(area: Rect, width: usize, rgb: u32) {
    graphics::rect_rgb(area.x, area.y, area.w, width, rgb);
    graphics::rect_rgb(area.x, area.bottom() - width, area.w, width, rgb);
    graphics::rect_rgb(area.x, area.y, width, area.h, rgb);
    graphics::rect_rgb(area.right() - width, area.y, width, area.h, rgb);
}

// 塗りつぶした円
fn disc(cx: usize, cy: usize, r: usize, rgb: u32) {
    for dy in 0..=2 * r {
        let y = dy.abs_diff(r);
        let mut half = 0;
        while (half + 1) * (half + 1) + y * y <= r * r {
            half += 1;
        }
        graphics::rect_rgb(cx - half, cy - r + dy, 2 * half + 1, 1, rgb);
    }
}

fn heading(page: Page) -> &'static [u8] {
    match page {
        Page::Welcome => text("Install Kingy", "Kingy のインストール"),
        Page::Target => text("Choose where to install", "インストール先の選択"),
        Page::Method => text("Choose how to install", "インストール方法"),
        Page::Confirm => text("Erase this data?", "データを消去しますか？"),
        Page::Installing => text("Installing", "インストール中"),
        Page::Done => text("Installation complete", "インストールが完了しました"),
        Page::Failed => text("Installation failed", "インストールに失敗しました"),
    }
}

fn draw(ui: &Ui) {
    graphics::compose(|| {
        graphics::rect_rgb(0, 0, graphics::width(), graphics::height(), desktop::BACKGROUND);
        let window = window();
        graphics::rect_rgb(window.x, window.y, window.w, window.h, WHITE);
        border(window, 1, BORDER);
        graphics::rect_rgb(window.x, window.y, window.w, TITLE, TITLE_BAR);
        font::draw_small_text(window.x + 16, window.y + (TITLE - 16) / 2, text("Kingy Installer", "Kingy インストーラー"), color::WHITE);
        font::draw_text(window.x + PAD, window.y + TITLE + PAD, heading(ui.page), color::BLACK);

        let (x, y) = body();
        match ui.page {
            Page::Welcome => {
                paragraph(x, y, text("Kingy will be installed on this computer's internal storage.", "このコンピューターの内蔵ストレージに Kingy をインストールします。"), color::BLACK);
            }
            Page::Target if ui.count == 0 => paint_failure(text("No disk to install to", "インストールできるディスクがありません")),
            Page::Target => {
                for (i, &disk) in ui.targets[..ui.count].iter().enumerate() {
                    paint_row(row_rect(i), i, disk, i == ui.selected);
                }
            }
            Page::Method => paint_methods(ui),
            Page::Confirm => paint_confirm(ui),
            Page::Installing => paint_progress(Step::Partition, 0, 1, true),
            Page::Done if ui.entry => {
                let (x, y) = body();
                paragraph(x, y, text("Start from the USB drive again to add Kingy to the boot menu.", "もう一度 USB メモリから起動すると、起動メニューに Kingy が追加されます。"), color::BLACK);
            }
            Page::Done => {}
            Page::Failed => paint_failure(ui.error),
        }
        for (i, (action, area)) in buttons(ui).into_iter().flatten().enumerate() {
            paint_button(area, label(action), i == ui.focus, enabled(ui, action));
        }
        Rect::new(0, 0, graphics::width(), graphics::height()).pixels()
    });
}

// 幅に収まるように折り返す。描いた高さを返す
fn paragraph(x: usize, y: usize, text: &[u8], color: u8) -> usize {
    let (mut rest, mut line_y) = (text, y);
    while !rest.is_empty() {
        let (len, _) = font::fit(rest, rest.len(), content_width(), true);
        let len = len.max(1);
        font::draw_small_text(x, line_y, &rest[..len], color);
        (rest, line_y) = (&rest[len..], line_y + SMALL_LINE);
    }
    line_y - y
}

fn paint_button(area: Rect, label: &[u8], focused: bool, enabled: bool) {
    graphics::rect_rgb(area.x, area.y, area.w, area.h, FACE);
    if focused && enabled {
        border(area, 2, ACCENT);
    } else {
        border(area, 1, BORDER);
    }
    let width = small_width(label);
    font::draw_small_text(area.x + area.w.saturating_sub(width) / 2, area.y + (area.h - 16) / 2, label, if enabled { color::BLACK } else { color::GRAY });
}

// 選べる枠。選んでいれば色と太い枠
fn paint_box(area: Rect, selected: bool, usable: bool) {
    let fill = if selected { SELECTED } else if usable { WHITE } else { DISABLED };
    graphics::rect_rgb(area.x, area.y, area.w, area.h, fill);
    if selected {
        border(area, 2, ACCENT);
    } else {
        border(area, 1, BORDER);
    }
}

fn paint_row(area: Rect, index: usize, disk: usize, selected: bool) {
    paint_box(area, selected, true);
    let mut name = Text::new();
    disk_name(index, disk, &mut name);
    font::draw_small_text(area.x + 12, area.y + 8, name.as_bytes(), color::BLACK);
    let mut capacity = Text::new();
    size(disks()[disk].as_ref().map_or(0, |ahci| ahci.sectors), &mut capacity);
    font::draw_small_text(area.right() - 12 - small_width(capacity.as_bytes()), area.y + 8, capacity.as_bytes(), color::BLACK);
    let mut contents = Text::new();
    summary(disk, &mut contents);
    // 入りきらなければ、末尾を「...」にする
    let width = area.w - 24;
    if small_width(contents.as_bytes()) > width {
        let (len, _) = font::fit(contents.as_bytes(), contents.len.min(contents.bytes.len() - 3), width - small_width(b"..."), true);
        contents.len = len;
        contents.push(b"...");
    }
    font::draw_small_text(area.x + 12, area.y + 8 + SMALL_LINE, contents.as_bytes(), color::GRAY);
}

// 消すもの（ディスクかパーティション）の名前と大きさと、入っているもの
fn paint_confirm(ui: &Ui) {
    let disk = ui.targets[ui.selected];
    let (mut name, mut contents) = (Text::new(), Text::new());
    let sectors = match ui.method.and_then(|method| if let Method::Replace(i) = method { map(disk)?.parts[i] } else { None }) {
        Some(part) => {
            part_name(&part, &mut name);
            part.sectors()
        }
        None => {
            disk_name(ui.selected, disk, &mut name);
            summary(disk, &mut contents);
            disks()[disk].as_ref().map_or(0, |ahci| ahci.sectors)
        }
    };
    name.push(b"  ");
    size(sectors, &mut name);
    let (x, y) = body();
    let height = paragraph(x, y, name.as_bytes(), color::RED);
    paragraph(x, y + height, contents.as_bytes(), color::GRAY);
}

// パーティションの名前。なければ番号
fn part_name(part: &Part, out: &mut Text) {
    if part.name().is_empty() {
        out.push(text("partition ", "パーティション "));
        out.number(part.entry as u64 + 1);
    } else {
        out.push(part.name());
    }
}

fn paint_methods(ui: &Ui) {
    let (x, y) = body();
    let disk = ui.targets[ui.selected];
    let mut name = Text::new();
    disk_name(ui.selected, disk, &mut name);
    name.push(b"  ");
    size(disks()[disk].as_ref().map_or(0, |ahci| ahci.sectors), &mut name);
    font::draw_small_text(x, y, name.as_bytes(), color::GRAY);

    for (next, area) in scroll_buttons(ui).into_iter().flatten() {
        paint_button(area, if next { text("Next", "次へ") } else { text("Previous", "前へ") }, false, true);
    }
    for (index, method) in shown_methods(ui).enumerate() {
        let area = option_rect(ui, index);
        let layout = layout_for(ui, method);
        let usable = layout.is_ok();
        let selected = ui.method == Some(method);
        paint_box(area, selected, usable);

        // ラジオボタン
        let (cx, cy) = (area.x + 22, area.y + OPTION_PAD + 8);
        disc(cx, cy, 8, if selected { ACCENT } else if usable { 0x707070 } else { 0xC0C0C0 });
        disc(cx, cy, 6, if usable { WHITE } else { DISABLED });
        if selected {
            disc(cx, cy, 4, ACCENT);
        }

        let (title, note, ink) = option_text(ui, method);
        let mut line = area.y + OPTION_PAD;
        font::draw_small_text(area.x + 40, line, title.as_bytes(), ink);
        if note.len > 0 {
            line += SMALL_LINE;
            font::draw_small_text(area.x + 40, line, note.as_bytes(), color::GRAY);
        }
        let bar = Rect::new(area.x + 40, line + 16 + BAR_GAP, area.w - 54, BAR_H);
        let kingy = match layout {
            Ok(Layout::Free { start, sectors } | Layout::Replace { start, sectors, .. }) => Some(Kingy::Area(start, sectors)),
            Ok(_) => Some(Kingy::Whole),
            Err(_) => None,
        };
        paint_disk_bar(bar, disk, kingy);
    }
}

// 選択肢の見出しと説明（なければ空）と、見出しの色
fn option_text(ui: &Ui, method: Method) -> (Text, Text, u8) {
    let disk = ui.targets[ui.selected];
    let layout = layout_for(ui, method);
    let mut title = Text::new();
    let mut note = Text::new();
    let mut ink = if layout.is_ok() { color::BLACK } else { color::GRAY };
    match method {
        Method::Free => {
            let mut os = Text::new();
            os_names(disk, &mut os);
            let os = os.as_bytes();
            match (os.is_empty(), japanese()) {
                (false, true) => {
                    title.push(os);
                    title.push(" を残してインストール".as_bytes());
                }
                (false, false) => {
                    title.push(b"Install and keep ");
                    title.push(os);
                }
                (true, _) => title.push(text("Install into unallocated space", "未割り当て領域にインストール")),
            }
            match layout {
                Ok(Layout::Free { sectors, .. }) if japanese() => {
                    note.push("未割り当て領域 ".as_bytes());
                    size(sectors, &mut note);
                    note.push(" を使います".as_bytes());
                }
                Ok(Layout::Free { sectors, .. }) => {
                    note.push(b"Uses ");
                    size(sectors, &mut note);
                    note.push(b" of unallocated space");
                }
                Ok(_) => {}
                Err(reason) => note.push(reason),
            }
        }
        Method::Replace(i) => {
            let part = map(disk).and_then(|map| map.parts[i]);
            let mut name = Text::new();
            if let Some(part) = part {
                part_name(&part, &mut name);
            }
            if japanese() {
                title.push("「".as_bytes());
                title.push(name.as_bytes());
                title.push("」に上書きしてインストール".as_bytes());
            } else {
                title.push(b"Install over ");
                title.push(name.as_bytes());
            }
            if let Err(reason) = layout {
                note.push(reason);
            }
        }
        Method::Erase => {
            title.push(text("Erase the disk and install", "ディスクを消去してインストール"));
            ink = color::RED;
        }
    }
    (title, note, ink)
}

// 帯の中で Kingy が入る場所
enum Kingy {
    Whole,
    Area(u64, u64), // 開始位置, セクタ数
}

// ディスクの使い方を横長の帯で描く。kingy があれば、そこを Kingy の色にする
fn paint_disk_bar(bar: Rect, disk: usize, kingy: Option<Kingy>) {
    let total = disks()[disk].as_ref().map_or(1, |ahci| ahci.sectors).max(1);
    let x_at = |lba: u64| bar.x + (bar.w as u64 * lba.min(total) / total) as usize;
    graphics::rect_rgb(bar.x, bar.y, bar.w, bar.h, UNUSED);
    if let Some(Kingy::Whole) = kingy {
        segment(bar.x, bar.right(), bar, ACCENT, b"Kingy", Some(total), color::WHITE);
    } else {
        for part in map(disk).iter().flat_map(|map| map.parts.iter().flatten()) {
            let (fill, ink) = match part.kind {
                Kind::Efi => (0xD0D0D0, color::BLACK),
                Kind::Mac => (0xA9B8C8, color::BLACK),
                Kind::Windows => (0xA9C4B4, color::BLACK),
                Kind::Linux => (0xD8C8A0, color::BLACK),
                Kind::Kingy => (0x9FB8D8, color::BLACK),
                Kind::Data | Kind::Other => (0xC8C8C8, color::BLACK),
            };
            let size = (part.kind != Kind::Efi).then(|| part.sectors());
            let name = if matches!(part.kind, Kind::Data | Kind::Other) { part.name() } else { kind_name(part.kind) };
            segment(x_at(part.start), x_at(part.end + 1), bar, fill, name, size, ink);
        }
        if let Some(Kingy::Area(start, sectors)) = kingy {
            segment(x_at(start), x_at(start + sectors), bar, ACCENT, b"Kingy", Some(sectors), color::WHITE);
        }
    }
    border(bar, 1, 0x888888);
}

// 帯の一区切り。幅が足りれば「名前 N GB」を書く
fn segment(left: usize, right: usize, bar: Rect, fill: u32, name: &[u8], sectors: Option<u64>, ink: u8) {
    let width = right.saturating_sub(left).max(2);
    graphics::rect_rgb(left, bar.y, width, bar.h, fill);
    graphics::rect_rgb(left, bar.y, 1, bar.h, WHITE);
    let mut label = Text::new();
    label.push(name);
    if let Some(sectors) = sectors.filter(|_| !name.is_empty()) {
        label.push(b" ");
        size(sectors, &mut label);
    }
    let (len, _) = font::fit(label.as_bytes(), label.len, width.saturating_sub(10), true);
    if len == label.len {
        font::draw_small_text(left + 6, bar.y + (bar.h - 16) / 2, label.as_bytes(), ink);
    }
}

fn step_text(step: Step) -> &'static [u8] {
    match step {
        Step::Boot => text("Writing the boot area", "ブート領域を書き込んでいます"),
        Step::Partition => text("Creating a partition", "パーティションを作成しています"),
        Step::Format => text("Formatting", "フォーマットしています"),
        Step::Copy => text("Copying files", "ファイルをコピーしています"),
        Step::Kernel => text("Writing the kernel", "カーネルを書き込んでいます"),
    }
}

fn progress_bar() -> Rect {
    let (x, y) = body();
    Rect::new(x, y + 16, content_width(), 18)
}

fn status_line() -> Rect {
    let bar = progress_bar();
    Rect::new(bar.x, bar.bottom() + 12, bar.w, SMALL_LINE)
}

// 全体のうち、どこまで進んだか（千分率）。ファイルのコピーがほとんどを占める
fn permille(step: Step, done: u64, total: u64) -> u64 {
    let (start, span) = match step {
        Step::Boot | Step::Partition => (0, 30),
        Step::Format => (30, 50),
        Step::Copy => (80, 870),
        Step::Kernel => (950, 50),
    };
    start + span * done.min(total) / total.max(1)
}

fn paint_progress(step: Step, done: u64, total: u64, with_status: bool) {
    let bar = progress_bar();
    graphics::rect_rgb(bar.x, bar.y, bar.w, bar.h, TRACK);
    graphics::rect_rgb(bar.x, bar.y, (bar.w as u64 * permille(step, done, total) / 1000) as usize, bar.h, ACCENT);
    if with_status {
        let line = status_line();
        graphics::rect_rgb(line.x, line.y, line.w, line.h, WHITE);
        font::draw_small_text(line.x, line.y, step_text(step), color::BLACK);
    }
}

// インストール中の画面のうち、バー（と、段階が変わったら一言）だけを描き直す
fn draw_progress(step: Step, done: u64, total: u64, step_changed: bool) {
    graphics::compose(|| {
        paint_progress(step, done, total, step_changed);
        progress_bar().union(status_line()).pixels()
    });
}

// 理由と、ログの最後の数行
fn paint_failure(reason: &[u8]) {
    let (x, y) = body();
    let height = paragraph(x, y, reason, color::RED);
    let top = y + height + 10;
    let bottom = window().bottom() - PAD - BUTTON_H - 16;
    let area = Rect::new(x, top, content_width(), bottom.saturating_sub(top));
    graphics::rect_rgb(area.x, area.y, area.w, area.h, LOG_BACKGROUND);
    border(area, 1, BORDER);

    let log = unsafe { &mut *(&raw mut LOG_COPY) };
    let (_, len) = log::read(0, log);
    let lines = area.h.saturating_sub(12) / SMALL_LINE;
    let shown = log[..len].split(|&c| c == b'\n').filter(|line| !line.is_empty());
    let skip = shown.clone().count().saturating_sub(lines);
    for (i, line) in shown.skip(skip).enumerate() {
        let (fit, _) = font::fit(line, line.len(), area.w - 16, true);
        font::draw_small_text(area.x + 8, area.y + 6 + i * SMALL_LINE, &line[..fit], color::BLACK);
    }
}

fn model(ahci: &Ahci) -> &[u8] {
    let end = ahci.model.iter().rposition(|&c| c != b' ' && c != 0).map_or(0, |i| i + 1);
    let start = ahci.model[..end].iter().position(|&c| c != b' ').unwrap_or(end);
    &ahci.model[start..end]
}

struct Text {
    bytes: [u8; 160],
    len: usize,
}

impl Text {
    fn new() -> Text {
        Text { bytes: [0; 160], len: 0 }
    }

    fn push(&mut self, bytes: &[u8]) {
        let n = bytes.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
    }

    fn number(&mut self, value: u64) {
        self.push(crate::syscall::decimal(value, &mut [0; 20]));
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}
