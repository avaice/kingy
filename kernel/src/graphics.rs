use crate::system_ui::BAR_HEIGHT;

// stage2 が 0x600 に置いた画面の情報（stage2.asm の fb_addr〜fb_height と同じ並び）
#[repr(C)]
struct Mode {
    vram: u32,   // VRAMのアドレス
    pitch: u16,  // 1行のバイト数（幅 × 4 より大きいことがある）
    width: u16,
    height: u16,
}

const MODE: *mut Mode = 0x600 as *mut Mode;

fn mode() -> &'static Mode {
    unsafe { &*MODE }
}

// 画面のモードを切り替えた後に、新しい画面の情報にする
pub fn set_mode(vram: u32, pitch: u16, width: u16, height: u16) {
    unsafe {
        CURSOR.position = None;
        CURSOR.visible = false;
        *MODE = Mode { vram, pitch, width, height };
        OVERLAY = [0; 4]; // 重ねていた表示は、場所が変わるので捨てる
    }
}

// 倍率（%）。描くときの座標と大きさは、この倍率を掛けた画素に描く
static mut SCALE: usize = 100;

pub fn scale() -> usize {
    unsafe { SCALE }
}

pub fn set_scale(scale: usize) {
    unsafe { SCALE = scale };
}

// 座標 v の画素の位置
pub fn px(v: usize) -> usize {
    v.saturating_mul(scale()) / 100
}

// 描画時に切り捨てた境界を含め、画素が属する論理座標を返す。
pub fn logical(pixel: usize) -> usize {
    ((pixel + 1) * 100 - 1) / scale()
}

// 画面の大きさ（画素数を倍率で割ったもの）
pub fn width() -> usize {
    pixel_width() * 100 / scale()
}

pub fn height() -> usize {
    pixel_height() * 100 / scale()
}

// 画面の画素数
pub fn pixel_width() -> usize {
    mode().width as usize
}

pub fn pixel_height() -> usize {
    mode().height as usize
}

fn pitch() -> usize {
    mode().pitch as usize
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> usize { self.x.saturating_add(self.w) }
    pub fn bottom(self) -> usize { self.y.saturating_add(self.h) }

    pub fn contains(self, x: usize, y: usize) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (x < right && y < bottom).then(|| Self::new(x, y, right - x, bottom - y))
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }

    pub fn pixels(self) -> Self {
        let (x, y) = (px(self.x), px(self.y));
        let right = match self.right() {
            r if r == width() => pixel_width(),
            r if r == ORIGIN + width() => px(ORIGIN) + pixel_width(),
            r => px(r),
        };
        let bottom = if self.bottom() == height() { pixel_height() } else { px(self.bottom()) };
        Self::new(x, y, right - x, bottom - y)
    }
}

pub const BYTES_PER_PIXEL: usize = 4; // 1画素 = 0x00RRGGBB

// VGAの色定義
#[allow(dead_code)]
pub mod color {
    pub const BLACK: u8 = 0;
    pub const BLUE: u8 = 1;
    pub const GREEN: u8 = 2;
    pub const CYAN: u8 = 3;
    pub const RED: u8 = 4;
    pub const MAGENTA: u8 = 5;
    pub const BROWN: u8 = 6;
    pub const LIGHT_GRAY: u8 = 7;
    pub const GRAY: u8 = 8;
    pub const LIGHT_BLUE: u8 = 9;
    pub const LIGHT_GREEN: u8 = 10;
    pub const LIGHT_CYAN: u8 = 11;
    pub const LIGHT_RED: u8 = 12;
    pub const LIGHT_MAGENTA: u8 = 13;
    pub const YELLOW: u8 = 14;
    pub const WHITE: u8 = 15;
}

#[path = "../../shared/gfx.rs"]
mod gfx;
use gfx::{PALETTE, font_bit};

static mut CANVAS: usize = 0; // 描く先。0 なら画面
static mut CANVAS_IS_APP: bool = false; // 描く先が、アプリの画面のバッファ

// 窓は画面の左にもはみ出せるよう、横の座標を ORIGIN だけずらして持つ。倍率を掛けても割り切れる値
pub const ORIGIN: usize = 10000;
static mut SHIFT: usize = 0; // view の間、描く関数の横の座標から引く画素数
static mut CLIP: Option<Rect> = None; // view の間、描いてよい範囲（画面の画素）

// draw の間、描く関数は ORIGIN だけずらした座標を受け取り、clip（画面の画素）の中だけに描く
pub fn view(clip: Rect, draw: impl FnOnce()) {
    unsafe { (SHIFT, CLIP) = (px(ORIGIN), Some(clip)) };
    draw();
    unsafe { (SHIFT, CLIP) = (0, None) };
}

// ずらした画素の範囲を、画面の画素の範囲にする（画面の外は切る）
pub fn unshift(area: Rect) -> Option<Rect> {
    let shift = px(ORIGIN);
    let left = area.x.saturating_sub(shift);
    let right = area.right().saturating_sub(shift).min(pixel_width());
    Rect::new(left, area.y, right.saturating_sub(left), area.h).intersect(Rect::new(0, 0, pixel_width(), pixel_height()))
}

// 描く範囲（画素）を画面の画素に戻し、画面と clip に収める
fn clip(left: usize, top: usize, right: usize, bottom: usize) -> Option<Rect> {
    let shift = unsafe { SHIFT };
    let (left, right) = (left.saturating_sub(shift), right.saturating_sub(shift));
    let mut area = Rect::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top));
    if let Some(clip) = unsafe { CLIP } {
        area = area.intersect(clip)?;
    }
    area.intersect(Rect::new(0, 0, pixel_width(), if unsafe { CANVAS_IS_APP } { app_rows() } else { pixel_height() }))
}
static mut COMPOSITION: Option<(usize, usize)> = None; // 番地とページ数

fn composition_buffer() -> Option<usize> {
    use crate::memory::{self, PAGE_SIZE};
    let pages = screen_size().div_ceil(PAGE_SIZE);
    unsafe {
        if let Some((addr, old_pages)) = COMPOSITION {
            if pages == old_pages {
                return Some(addr);
            }
            for page in 0..old_pages {
                memory::free(addr + page * PAGE_SIZE);
            }
        }
        COMPOSITION = memory::alloc_contiguous(pages).map(|addr| (addr, pages));
        COMPOSITION.map(|(addr, _)| addr)
    }
}

// 割り込みを止めた状態で、更新範囲をメモリに描き終えてから画面に写す。
// draw は写す範囲の全画素を描き、その範囲を画素座標で返す。
pub fn compose(draw: impl FnOnce() -> Rect) {
    let buffer = composition_buffer();
    unsafe { (CANVAS, CANVAS_IS_APP) = (buffer.unwrap_or(0), false) };
    let area = draw();
    set_canvas(None);
    if let Some(buffer) = buffer {
        copy_rect(buffer, None, area.x, area.y, area.w, area.h);
    }
}

// 画面の area（画素）を、最後に合成した絵に戻す。合成のメモリがなければ false
pub fn restore(area: Rect) -> bool {
    let Some((buffer, _)) = (unsafe { COMPOSITION }) else { return false };
    on_screen(|| copy_rect(buffer, None, area.x, area.y, area.w, area.h));
    true
}

// VRAMのアドレスを返す
pub fn vram() -> usize {
    #[cfg(target_arch = "x86")]
    return crate::paging::framebuffer(vram_phys());
    #[cfg(target_arch = "x86_64")]
    return vram_phys();
}

pub fn vram_phys() -> usize {
    mode().vram as usize
}

// VRAMのバイト数
pub fn vram_size() -> usize {
    pitch() * pixel_height()
}

// 画面を控えるのに要るバイト数
pub fn screen_size() -> usize {
    pixel_width() * BYTES_PER_PIXEL * pixel_height()
}

// アプリの画面のバッファの行数。アプリの画面は BAR_HEIGHT の下から始まり、全画面なら画面と同じ高さになる
fn app_rows() -> usize {
    pixel_height() + px(BAR_HEIGHT)
}

// 画面が width × height 画素で倍率が scale のときの、アプリの画面のバッファのバイト数
pub fn app_size(width: usize, height: usize, scale: usize) -> usize {
    width * (height + BAR_HEIGHT * scale / 100) * BYTES_PER_PIXEL
}

fn app_bytes() -> usize {
    app_size(pixel_width(), pixel_height(), scale())
}

pub fn clear_buffer(buffer: usize, top: usize) {
    let start = px(top) * pixel_width() * BYTES_PER_PIXEL;
    unsafe { core::ptr::write_bytes((buffer + start) as *mut u8, 0, app_bytes() - start) };
}

pub fn copy_buffer(from: usize, to: usize, top: usize) {
    let start = px(top) * pixel_width() * BYTES_PER_PIXEL;
    unsafe {
        core::ptr::copy_nonoverlapping(
            (from + start) as *const u8,
            (to + start) as *mut u8,
            app_bytes() - start,
        );
    }
}

// 描く先の先頭と、1行のバイト数
// 控えは幅ぴったりに詰めてあるが、VRAMは1行が pitch バイト
fn target() -> (usize, usize) {
    match unsafe { CANVAS } {
        0 => (vram(), pitch()),
        canvas => (canvas, pixel_width() * BYTES_PER_PIXEL),
    }
}

// 1画素1bit（左が上位）の絵を zoom 倍にして、color で描く。bits は w × h の画素ぶん（1行は (w + 7) / 8 バイト）
// w と h は画素数（倍率を掛けない）
pub fn draw_bits(x: usize, y: usize, w: usize, h: usize, bits: &[u8], zoom: usize, color: u8) {
    if bits.len() < w.div_ceil(8) * h || zoom == 0 {
        return;
    }
    let (x, y) = (px(x), px(y));
    let Some(area) = clip(x, y, x.saturating_add(w * zoom), y.saturating_add(h * zoom)) else { return };
    let _cursor = hide_cursor_in(area);
    let (base, line) = target();
    let fg = PALETTE[color as usize % PALETTE.len()];
    let shift = unsafe { SHIFT };
    for py in area.y..area.bottom() {
        let dst = base + py * line;
        let hidden = hidden(py);
        for px in area.x..area.right() {
            if font_bit(bits, w, (px + shift - x) / zoom, (py - y) / zoom) {
                unsafe { core::ptr::write_volatile(pixel(dst, hidden, px), fg) };
            }
        }
    }
}

// 描く先を、アプリの画面のバッファに切り替える（None で画面に戻す）
pub fn set_canvas(canvas: Option<usize>) {
    unsafe { (CANVAS, CANVAS_IS_APP) = (canvas.unwrap_or(0), canvas.is_some()) };
}

// draw の間だけ、描く先を画面にする（割り込みの中から画面に描くとき用）
pub fn on_screen(draw: impl FnOnce()) {
    let saved = unsafe { (CANVAS, CANVAS_IS_APP) };
    unsafe { (CANVAS, CANVAS_IS_APP) = (0, false) };
    draw();
    unsafe { (CANVAS, CANVAS_IS_APP) = saved };
}

// from の (x, y) から w × h 画素を、画面（to が None）か別のアプリの画面の同じ位置に写す。数は画素数（倍率を掛けない）
pub fn copy_rect(from: usize, to: Option<usize>, x: usize, y: usize, w: usize, h: usize) {
    let right = x.saturating_add(w).min(pixel_width());
    let bottom = y.saturating_add(h).min(if to.is_some() { app_rows() } else { pixel_height() });
    if x >= right || y >= bottom {
        return;
    }
    let line = pixel_width() * BYTES_PER_PIXEL;
    for row in y..bottom {
        match to {
            None => put_row(from + row * line, row, x, right),
            Some(buffer) => copy_pixels(from + row * line, buffer + row * line, x, right),
        }
    }
}

// アプリの画面の source を、同じ大きさの destination に写す（clip の中だけ）
pub fn blit(buffer: usize, source: Rect, destination: Rect, area: Rect) {
    let Some(area) = destination.intersect(area) else { return };
    let Some(area) = clip(area.x, area.y, area.right(), area.bottom()) else { return };
    let _cursor = hide_cursor_in(area);
    let (base, line) = target();
    let stride = pixel_width();
    let shift = unsafe { SHIFT };
    for y in area.y..area.bottom() {
        let from = (buffer as *const u32).wrapping_add((source.y + y - destination.y) * stride + source.x);
        let row = (from as usize).wrapping_sub(destination.x * BYTES_PER_PIXEL).wrapping_add(shift * BYTES_PER_PIXEL);
        if unsafe { CANVAS == 0 } {
            put_row(row, y, area.x, area.right());
        } else {
            copy_pixels(row, base + y * line, area.x, area.right());
        }
    }
}

// x, yの位置からw, hの範囲を塗りつぶす
pub fn rect(x: usize, y: usize, w: usize, h: usize, color: u8) {
    rect_rgb(x, y, w, h, PALETTE[color as usize % PALETTE.len()]);
}

pub fn rect_rgb(x: usize, y: usize, w: usize, h: usize, rgb: u32) {
    // 画面の端まで届くなら、画素の端まで塗る（倍率で割り切れない画素が残らないように）
    let edge = |end: usize, size: usize, pixels: usize| if end >= size { pixels } else { px(end) };
    let (origin, shift) = if unsafe { SHIFT } == 0 { (0, 0) } else { (ORIGIN, px(ORIGIN)) };
    let right = edge(x.saturating_add(w), origin + width(), shift + pixel_width()); // saturating_addはその型が表現できる最大値を超えた場合に最大値を返す
    let (rows, pixels) = if unsafe { CANVAS_IS_APP } { (height() + BAR_HEIGHT, app_rows()) } else { (height(), pixel_height()) };
    let bottom = edge(y.saturating_add(h), rows, pixels);
    fill(px(x), px(y), right, bottom, rgb);
}

// 画素の番号で、(left, top) から (right, bottom) の手前までを塗りつぶす
fn fill(left: usize, top: usize, right: usize, bottom: usize, rgb: u32) {
    let Some(area) = clip(left, top, right, bottom) else { return };
    let (left, top, right, bottom) = (area.x, area.y, area.right(), area.bottom());
    let _cursor = hide_cursor_in(area);
    let (base, line) = target();
    for py in top..bottom {
        let row = base + py * line;
        match hidden(py) {
            None => {
                for px in left..right {
                    unsafe { core::ptr::write_volatile((row + px * BYTES_PER_PIXEL) as *mut u32, rgb) };
                }
            }
            hidden => {
                for px in left..right {
                    unsafe { core::ptr::write_volatile(pixel(row, hidden, px), rgb) };
                }
            }
        }
    }
}

// 画面全体を塗りつぶす
pub fn clear(color: u8) {
    fill(0, 0, pixel_width(), pixel_height(), PALETTE[color as usize % PALETTE.len()]); // 画素数が奇数でも、端まで塗る
}

// 重ねる表示（音量など、画面の上に数秒だけ出すもの）。
// 出している間は、その範囲に描かれるものを画面ではなく控えに描いておき、消すときに控えを画面へ戻す
const OVERLAY_PAGES: usize = 700; // スタートメニュー（420 × 420）を 200% で重ねられる大きさ
static mut UNDER: usize = 0;             // 控え。重ねた範囲の画素を、1行ずつ詰めて置く
static mut OVERLAY: [usize; 4] = [0; 4]; // 重ねている範囲（左, 上, 右, 下の画素）。出していなければ全部 0
static mut ON_OVERLAY: bool = false;     // 重ねる表示そのものを描いている間

// 控えの場所を借りる（起動時に1回）
pub fn reserve_overlay() {
    unsafe { UNDER = crate::memory::alloc_contiguous(OVERLAY_PAGES).unwrap_or(0) };
}

// 画面の py 行目のうち、重ねた表示の下になっている範囲 (左, 右) と、その行の控え（px 番目の画素は 控え + px × 4 にある）
fn hidden(py: usize) -> Option<(usize, usize, usize)> {
    let [left, top, right, bottom] = unsafe { OVERLAY };
    if py < top || py >= bottom || unsafe { CANVAS != 0 || ON_OVERLAY } {
        return None;
    }
    let row = unsafe { UNDER } + (py - top) * (right - left) * BYTES_PER_PIXEL;
    Some((left, right, row.wrapping_sub(left * BYTES_PER_PIXEL)))
}

// row の行の px 番目の画素を書く場所。重ねた表示の下なら、控えの中
fn pixel(row: usize, hidden: Option<(usize, usize, usize)>, px: usize) -> *mut u32 {
    let row = match hidden {
        Some((left, right, under)) if (left..right).contains(&px) => under,
        _ => row,
    };
    (row + px * BYTES_PER_PIXEL) as *mut u32
}

// from の行の left〜right 画素を、to の行の同じ位置に写す
// アプリの画面のバッファ from の (sx, sy) から w × h 画素を、to の (dx, dy) に写す
pub fn copy_shifted(from: usize, sx: usize, sy: usize, to: usize, dx: usize, dy: usize, w: usize, h: usize) {
    let (width, height) = (pixel_width(), app_rows());
    let w = w.min(width.saturating_sub(sx)).min(width.saturating_sub(dx));
    let h = h.min(height.saturating_sub(sy)).min(height.saturating_sub(dy));
    let line = width * BYTES_PER_PIXEL;
    for row in 0..h {
        let (src, dst) = (from + (sy + row) * line + sx * BYTES_PER_PIXEL, to + (dy + row) * line + dx * BYTES_PER_PIXEL);
        unsafe { core::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, w * BYTES_PER_PIXEL) };
    }
}

fn copy_pixels(from: usize, to: usize, left: usize, right: usize) {
    if left < right {
        let (start, len) = (left * BYTES_PER_PIXEL, (right - left) * BYTES_PER_PIXEL);
        unsafe { core::ptr::copy_nonoverlapping((from + start) as *const u8, (to + start) as *mut u8, len) };
    }
}

// from の行の left〜right 画素を、画面の py 行目に写す
fn put_row(from: usize, py: usize, left: usize, right: usize) {
    let to = vram() + py * pitch();
    match hidden(py) {
        None => copy_visible_pixels(from, to, py, left, right),
        Some((hidden_left, hidden_right, under)) => {
            copy_visible_pixels(from, to, py, left, right.min(hidden_left));
            copy_pixels(from, under, left.max(hidden_left), right.min(hidden_right));
            copy_visible_pixels(from, to, py, left.max(hidden_right), right);
        }
    }
}

// 画面の (x, y) から w × h に、draw で表示を重ねる。もう出ていれば、描き直す
pub fn show_overlay(x: usize, y: usize, w: usize, h: usize, draw: impl FnOnce()) {
    let area = [px(x), px(y), px(x + w).min(pixel_width()), px(y + h).min(pixel_height())];
    let [left, top, right, bottom] = area;
    unsafe {
        if UNDER == 0 || left >= right || top >= bottom || (right - left) * (bottom - top) * BYTES_PER_PIXEL > OVERLAY_PAGES * 4096 {
            return;
        }
        let current = OVERLAY;
        let [old_left, old_top, old_right, old_bottom] = current;
        let area_rect = Rect::new(left, top, right - left, bottom - top);
        let affected = if old_right > old_left {
            area_rect.union(Rect::new(old_left, old_top, old_right - old_left, old_bottom - old_top))
        } else {
            area_rect
        };
        let _cursor = hide_cursor_in(affected);
        if current != area {
            hide_overlay();
            for py in top..bottom {
                let row = UNDER + (py - top) * (right - left) * BYTES_PER_PIXEL;
                copy_pixels(vram() + py * pitch(), row.wrapping_sub(left * BYTES_PER_PIXEL), left, right); // そこにあった絵を控える
            }
            OVERLAY = area;
        }
        ON_OVERLAY = true;
        on_screen(draw);
        ON_OVERLAY = false;
    }
}

// 重ねた表示を消して、その下にあるはずの絵を画面に戻す
pub fn hide_overlay() {
    unsafe {
        let [left, top, right, bottom] = OVERLAY;
        let _cursor = hide_cursor_in(Rect::new(left, top, right - left, bottom - top));
        OVERLAY = [0; 4];
        for py in top..bottom {
            let row = UNDER + (py - top) * (right - left) * BYTES_PER_PIXEL;
            copy_pixels(row.wrapping_sub(left * BYTES_PER_PIXEL), vram() + py * pitch(), left, right);
        }
    }
}

// ポインターは音量表示より手前に置く。画面を更新する前に、当たる部分だけ元へ戻す。
struct Shape {
    rows: &'static [&'static [u8]], // # は黒、o は白、. は透明。幅 16・高さ 18 まで
    hot: (usize, usize),            // 指している点
}
const ARROW: Shape = Shape {
    rows: &[
        b"#...........", b"##..........", b"#o#.........", b"#oo#........",
        b"#ooo#.......", b"#oooo#......", b"#ooooo#.....", b"#oooooo#....",
        b"#ooooooo#...", b"#oooooooo#..", b"#ooooooooo#.", b"#oooo#######",
        b"#oo#o#......", b"#o#.#o#.....", b"##..#o#.....", b"#....#o#....",
        b".....#o#....", b"......#.....",
    ],
    hot: (0, 0),
};
const RESIZE: Shape = Shape {
    rows: &[
        b"#######........", b"#ooooo#........", b"#oooo#.........", b"#ooo#..........",
        b"#oo#o#.........", b"#o#.#o#........", b"##...#o#.......", b"......#o#......",
        b".......#o#...##", b"........#o#.#o#", b".........#o#oo#", b"..........#ooo#",
        b".........#oooo#", b"........#ooooo#", b"........#######",
    ],
    hot: (7, 7),
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Arrow,
    Resize, // 右下へ大きさを変える
}

const CURSOR_WIDTH: usize = 32; // 最大 200%
const CURSOR_PIXELS: usize = CURSOR_WIDTH * 36;
struct Cursor {
    position: Option<(usize, usize)>,
    pointer: Pointer,
    visible: bool,
    under: [u32; CURSOR_PIXELS], // 形を置いた範囲（cursor_bounds）の画素
}

static mut CURSOR: Cursor = Cursor { position: None, pointer: Pointer::Arrow, visible: false, under: [0; CURSOR_PIXELS] };

fn shape() -> &'static Shape {
    match unsafe { CURSOR.pointer } {
        Pointer::Arrow => &ARROW,
        Pointer::Resize => &RESIZE,
    }
}

// 形の左上を置く画素。画面の外なら負
fn cursor_origin(x: usize, y: usize) -> (isize, isize) {
    let (hx, hy) = shape().hot;
    (x as isize - px(hx) as isize, y as isize - px(hy) as isize)
}

// 形を置く範囲のうち、画面の中
fn cursor_bounds(x: usize, y: usize) -> Rect {
    let (ox, oy) = cursor_origin(x, y);
    let rows = shape().rows;
    let right = (ox + px(rows[0].len()) as isize).clamp(0, pixel_width() as isize) as usize;
    let bottom = (oy + px(rows.len()) as isize).clamp(0, pixel_height() as isize) as usize;
    let (left, top) = (ox.max(0) as usize, oy.max(0) as usize);
    Rect::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top))
}

// 画面の (sx, sy) に置く形の画素
fn cursor_mark(x: usize, y: usize, sx: usize, sy: usize) -> u8 {
    let (ox, oy) = cursor_origin(x, y);
    let (dx, dy) = ((sx as isize - ox) as usize, (sy as isize - oy) as usize);
    shape().rows[dy * 100 / scale()][dx * 100 / scale()]
}

// 合成した画面を写す間もポインターは画面に残し、その下の控えだけ更新する。
fn copy_visible_pixels(from: usize, to: usize, y: usize, left: usize, right: usize) {
    if left >= right {
        return;
    }
    let cursor = unsafe { &mut *(&raw mut CURSOR) };
    if let Some((x, top)) = cursor.position.filter(|_| cursor.visible) {
        let bounds = cursor_bounds(x, top);
        if let Some(overlap) = bounds.intersect(Rect::new(left, y, right - left, 1)) {
            copy_pixels(from, to, left, overlap.x);
            for px in overlap.x..overlap.right() {
                let offset = px * BYTES_PER_PIXEL;
                if cursor_mark(x, top, px, y) == b'.' {
                    copy_pixels(from, to, px, px + 1);
                } else {
                    let i = (y - bounds.y) * CURSOR_WIDTH + px - bounds.x;
                    cursor.under[i] = unsafe { ((from + offset) as *const u32).read() };
                }
            }
            copy_pixels(from, to, overlap.right(), right);
            return;
        }
    }
    copy_pixels(from, to, left, right);
}

fn paint_cursor(show: bool) {
    let cursor = unsafe { &mut *(&raw mut CURSOR) };
    let Some((x, y)) = cursor.position else { return };
    if cursor.visible == show {
        return;
    }
    let bounds = cursor_bounds(x, y);
    for sy in bounds.y..bounds.bottom() {
        for sx in bounds.x..bounds.right() {
            let value = match cursor_mark(x, y, sx, sy) {
                b'#' => 0,
                b'o' => 0xFFFFFF,
                _ => continue,
            };
            let i = (sy - bounds.y) * CURSOR_WIDTH + sx - bounds.x;
            let p = (vram() + sy * pitch() + sx * BYTES_PER_PIXEL) as *mut u32;
            unsafe {
                if show {
                    cursor.under[i] = p.read_volatile();
                    p.write_volatile(value);
                } else {
                    p.write_volatile(cursor.under[i]);
                }
            }
        }
    }
    cursor.visible = show;
}

struct CursorGuard(bool);

impl Drop for CursorGuard {
    fn drop(&mut self) {
        if self.0 {
            paint_cursor(true);
        }
    }
}

fn hide_cursor_in(area: Rect) -> CursorGuard {
    if unsafe { CURSOR.visible && CANVAS == 0 } {
        if let Some((x, y)) = unsafe { CURSOR.position } {
            if area.intersect(cursor_bounds(x, y)).is_some() {
                paint_cursor(false);
                return CursorGuard(true);
            }
        }
    }
    CursorGuard(false)
}

pub fn move_cursor(position: Option<(usize, usize)>) {
    paint_cursor(false);
    unsafe { CURSOR.position = position };
    paint_cursor(true);
}

pub fn set_cursor(pointer: Pointer) {
    if unsafe { CURSOR.pointer } != pointer {
        paint_cursor(false);
        unsafe { CURSOR.pointer = pointer };
        paint_cursor(true);
    }
}
