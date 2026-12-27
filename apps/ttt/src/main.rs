#![no_std]
#![no_main]

use font::Fonts;
use kingy::{IDLE_MS, MouseButton, PointerKind, Surface, exit, get_key_code, pause, poll_pointer, screen_size, wait};
use ui::{Align, Canvas, Look, Point, Rect, skin};

kingy::app! {
    type: app,
    resizable: false,
    name: { en: "Tic Tac Toe", ja: "三目並べ" },
    icon: "assets/icon.png",
    small_icon: "assets/small_icon.png",
}

const CELL: i32 = 100;
const MARGIN: i32 = 8;
const STATUS: i32 = 16; // 盤の上の、結果を出す行
const BOARD: Point = Point { x: MARGIN, y: 2 * MARGIN + STATUS };
const SIZE: (u64, u64) = ((BOARD.x + 3 * CELL + MARGIN) as u64, (BOARD.y + 3 * CELL + MARGIN) as u64); // ウィンドウの中身の大きさ

struct Screen {
    surface: Surface,
    fonts: Fonts,
    look: Look,
}

impl Screen {
    fn new() -> Option<Screen> {
        // 枠の分を足して、中身を SIZE にする
        let (width, height) = screen_size();
        if let Some((outer_width, outer_height)) = kingy::window_size() {
            kingy::resize_window(SIZE.0 + outer_width - width, SIZE.1 + outer_height - height);
        }
        let surface = kingy::surface()?;
        let mut fonts = Fonts::new();
        loop {
            match Look::new(&mut fonts, surface.scale as i32) {
                Ok(look) => return Some(Screen { surface, fonts, look }),
                Err(missing) => fonts.add(kingy::font(&missing.file())?).ok()?,
            }
        }
    }

    fn draw(&mut self, x: usize, y: usize, board: [usize; 9], status: &str) {
        loop {
            self.paint(x, y, board, status);
            if self.surface.present(0, 0, self.surface.width, self.surface.height) {
                return;
            }
            // 画面の大きさが変わった
            let Some(surface) = kingy::surface() else { return };
            self.surface = surface;
        }
    }

    fn paint(&mut self, x: usize, y: usize, board: [usize; 9], status: &str) {
        let (width, height, stride) = (self.surface.width, self.surface.height, self.surface.stride);
        let look = self.look;
        let mut canvas = Canvas::with_stride(self.surface.pixels(), width, height, stride, &mut self.fonts, look);
        canvas.fill(canvas.bounds(), skin::FACE);

        let line = Rect::new(look.px(MARGIN), look.px(MARGIN), look.px(3 * CELL), look.px(STATUS));
        canvas.text(line, Align::Left, skin::INK, status);
        if !status.is_empty() {
            canvas.text(line, Align::Right, skin::INK, "[ESC] to continue..");
        }

        for (index, &mark) in board.iter().enumerate() {
            let (column, row) = (index / 3, index % 3);
            // 隣のマスと枠の線を重ねる
            let left = look.px(BOARD.x + column as i32 * CELL);
            let top = look.px(BOARD.y + row as i32 * CELL);
            let cell = Rect::new(left, top, look.px(CELL) + look.line(), look.px(CELL) + look.line());
            let face = if (x, y) == (column, row) { skin::SELECT } else { skin::CONTENT };
            canvas.fill(cell, skin::LINE);
            canvas.fill(cell.inset(look.line()), face);
            let inner = cell.inset(look.px(22));
            match mark {
                1 => {
                    canvas.round(inner, inner.w / 2, skin::ACCENT);
                    let hole = inner.inset(look.px(8));
                    canvas.round(hole, hole.w / 2, face);
                }
                2 => {
                    let clip = canvas.clip(inner);
                    let at = Point { x: left, y: top };
                    canvas.stroke(at, &[(44, 44), (156, 156)], 8, skin::CLOSE);
                    canvas.stroke(at, &[(156, 44), (44, 156)], 8, skin::CLOSE);
                    canvas.set_clip(clip);
                }
                _ => {}
            }
        }
    }
}

// 左のボタンを押したマス
fn clicked() -> Option<(usize, usize)> {
    while let Some(pointer) = poll_pointer() {
        if pointer.kind == PointerKind::Down(MouseButton::Left) {
            let cell = |v: i64, origin: i32| usize::try_from((v - i64::from(origin)).div_euclid(i64::from(CELL))).ok().filter(|&v| v < 3);
            if let (Some(x), Some(y)) = (cell(pointer.x, BOARD.x), cell(pointer.y, BOARD.y)) {
                return Some((x, y));
            }
        }
    }
    None
}

#[unsafe(no_mangle)]
fn main() {
    let Some(mut screen) = Screen::new() else { exit(1) };
    let mut x = 0;
    let mut y = 0;
    let mut turn = 0;
    let mut board = [0; 9];

    screen.draw(x, y, board, "");

    loop {
        // マスのクリックは、そのマスに動かして Enter を押したのと同じ
        let key = get_key_code().or_else(|| {
            (x, y) = clicked()?;
            Some(0x1C)
        });
        if let Some(key) = key {
            match key as u8 {
                0x48 if y > 0 => y -= 1,
                0x50 if y < 2 => y += 1,
                0x4B if x > 0 => x -= 1,
                0x4D if x < 2 => x += 1,
                0x1C => {
                    if board[x * 3 + y] != 0 {
                        continue;
                    }
                    board[x * 3 + y] = turn % 2 + 1;

                    turn += 1;

                    let winner = judge(board);
                    if winner == 0 {
                        if turn == 9 {
                            screen.draw(x, y, board, "Draw!");
                            pause();
                        }

                        loop {
                            let mut seed = rdtsc() | 1;
                            let cpu_x = xorshift(&mut seed) % 3;
                            let cpu_y = xorshift(&mut seed) % 3;
                            if board[cpu_x as usize * 3 + cpu_y as usize] != 0 {
                                continue;
                            }
                            board[cpu_x as usize * 3 + cpu_y as usize] = 2;
                            break;
                        }
                    }

                    turn += 1;
                }
                0x01 => exit(0),
                _ => continue,
            }

            match judge(board) {
                0 => screen.draw(x, y, board, ""),
                winner => {
                    screen.draw(x, y, board, if winner == 1 { "You win!" } else { "You lose!" });
                    pause();
                }
            }
        }
        wait(IDLE_MS);
    }
}

fn judge(board: [usize; 9]) -> usize {
    for i in 0..3 {
        if board[i * 3] == board[i * 3 + 1] && board[i * 3 + 1] == board[i * 3 + 2] {
            return board[i * 3];
        }
    }
    for i in 0..3 {
        if board[i] == board[i + 3] && board[i + 3] == board[i + 6] {
            return board[i];
        }
    }
    if board[0] == board[4] && board[4] == board[8] {
        return board[0];
    }
    if board[2] == board[4] && board[4] == board[6] {
        return board[2];
    }
    return 0;
}

fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi) };
    ((hi as u64) << 32) | lo as u64
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}
