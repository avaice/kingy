//! TypeScript のアプリを動かす。ハンドル: 1 = 記録、2 = アプリのフォルダ、3 = 使えるメモリ、4 = 画面
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{boxed::Box, format, string::String};
use core::arch::asm;
use i3engine_js::{Host, R, Value, Vm, builtins::method};
use user::{heap::Heap, *};

#[allow(dead_code)]
#[path = "../../../../shared/gfx.rs"]
mod gfx;

#[global_allocator]
static HEAP: Heap = Heap::new();

const MEMORY: u32 = 0x5000_0000;
const STACK: u32 = 1 << 20;
const TOTAL: u32 = 48 << 20;
const JS: usize = 16 << 20;
const PIXELS: u32 = 0x6000_0000;
const FILE: u32 = 0x7000_0000;
const FONTS: [(usize, &[u8]); 2] = [
    (16, include_bytes!("../../../../assets/fonts/font16.bin")),
    (24, include_bytes!("../../../../assets/fonts/font24.bin")),
];

struct Console;

impl Host for Console {
    fn uncaught(&mut self, message: &str) {
        say!(1, "uncaught {message}");
    }
    fn console(&mut self, _level: u8, message: &str) {
        say!(1, "app: {message}");
    }
}

/// フォルダのファイルを読む。渡されていないものは読めない
fn read(name: &str) -> Result<String, &'static str> {
    if name.len() > 8 {
        return Err("no such file");
    }
    let [a, b] = files::name(name);
    let m = call(2, [files::OPEN, a, b], 0).map_err(|_| "no folder")?;
    match m.words[0] {
        status::OK => {}
        status::DENIED => return Err("not allowed"),
        _ => return Err("no such file"),
    }
    attach(m.handle, FILE, 0).map_err(|_| "no memory")?;
    let bytes = unsafe { core::slice::from_raw_parts(FILE as *const u8, m.words[1] as usize) };
    let text = String::from_utf8_lossy(bytes).into_owned();
    let _ = close(m.handle);
    Ok(text)
}

fn read_text(vm: &mut Vm, _: Value, args: &[Value]) -> R<Value> {
    let name = vm.to_rust_string(args.first().copied().unwrap_or(Value::UNDEFINED))?;
    match read(&name) {
        Ok(text) => Ok(vm.new_str(&text)),
        Err(why) => Err(vm.type_error(&format!("{name}: {why}"))),
    }
}

static mut SIZE: (i32, i32) = (0, 0);

fn plot(x: i32, y: i32, color: u32) {
    let (width, height) = unsafe { SIZE };
    if (0..width).contains(&x) && (0..height).contains(&y) {
        unsafe { (PIXELS as *mut u32).add((y * width + x) as usize).write(color) };
    }
}

fn numbers<const N: usize>(vm: &mut Vm, args: &[Value]) -> R<[i32; N]> {
    let mut out = [0; N];
    for (to, from) in out.iter_mut().zip(args) {
        *to = vm.to_int32(*from)?;
    }
    Ok(out)
}

fn fill(vm: &mut Vm, _: Value, args: &[Value]) -> R<Value> {
    let [x, y, w, h, color] = numbers(vm, args)?;
    let (width, height) = unsafe { SIZE };
    for y in y.max(0)..y.saturating_add(h).min(height) {
        for x in x.max(0)..x.saturating_add(w).min(width) {
            plot(x, y, color as u32);
        }
    }
    Ok(Value::UNDEFINED)
}

fn text(vm: &mut Vm, _: Value, args: &[Value]) -> R<Value> {
    let text = vm.to_rust_string(args.first().copied().unwrap_or(Value::UNDEFINED))?;
    let [mut x, y, size, color] = numbers(vm, args.get(1..).unwrap_or(&[]))?;
    let (size, data) = if size >= 24 { FONTS[1] } else { FONTS[0] };
    let pages = gfx::font_pages(data, size).unwrap();
    for c in text.chars() {
        if let Some((bits, width)) = gfx::font_glyph(data, pages, size, c) {
            for (dy, dx) in (0..size).flat_map(|dy| (0..width).map(move |dx| (dy, dx))) {
                if gfx::font_bit(bits, width, dx, dy) {
                    plot(x + dx as i32, y + dy as i32, color as u32);
                }
            }
            x += width as i32;
        }
    }
    Ok(vm.number(x as f64))
}

fn present(vm: &mut Vm, _: Value, _: &[Value]) -> R<Value> {
    match call(4, [screen::PRESENT, 0, 0], 0) {
        Ok(_) => Ok(Value::UNDEFINED),
        Err(_) => Err(vm.type_error("no screen")),
    }
}

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    attach(3, MEMORY, 0).unwrap();
    HEAP.give((MEMORY + STACK) as usize, (TOTAL - STACK) as usize);
    // エンジンは深く再帰するので、渡されたメモリの先頭をスタックにする
    unsafe { asm!("mov esp, {}", "xor ebp, ebp", "call {}", "ud2", in(reg) MEMORY + STACK - 16, sym run, options(noreturn)) }
}

extern "C" fn run() -> ! {
    let surface = call(4, [screen::SURFACE, 0, 0], 0).unwrap();
    attach(surface.handle, PIXELS, 0).unwrap();
    unsafe { SIZE = (surface.words[0] as i32, surface.words[1] as i32) };

    let mut vm = Vm::new(JS);
    vm.host = Some(Box::new(Console));
    let kingy = vm.new_plain();
    let global = vm.global;
    vm.put_str(global, "kingy", kingy, 0);
    method(&mut vm, kingy, "readText", 1, read_text);
    method(&mut vm, kingy, "fill", 5, fill);
    method(&mut vm, kingy, "text", 5, text);
    method(&mut vm, kingy, "present", 0, present);
    vm.put_str(kingy, "width", Value::smi(surface.words[0] as i32), 0);
    vm.put_str(kingy, "height", Value::smi(surface.words[1] as i32), 0);

    let result = read("hello.ts")
        .map_err(String::from)
        .and_then(|source| i3engine_js::strip_types(&source, "hello.ts"))
        .and_then(|source| vm.eval_script(&source, "hello.ts"));
    if let Err(e) = result {
        say!(1, "{e}");
        exit(1);
    }
    exit(0)
}
