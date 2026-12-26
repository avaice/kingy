//! ファイルサービス。中身はメモリに置く。ハンドル: 1 = 受け口、2 = メモリ
#![no_std]
#![no_main]

use user::*;

const FILES: [(u32, &str, &str); 4] = [
    (1, "a.txt", "hello from memo"),
    (2, "key", "top secret"),
    (3, "hello.ts", include_str!("../../../apps/hello.ts")),
    (3, "note.txt", "このファイルは、渡されたフォルダにあります"),
];
const AREA: u32 = 0x5000_0000;

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    let mut regions = [(0, 0); FILES.len()];
    let mut address = AREA;
    for (i, (_, _, text)) in FILES.iter().enumerate() {
        let pages = (text.len() as u32).div_ceil(PAGE);
        let region = create(2, REGION, pages).unwrap();
        attach(region, address, 0).unwrap();
        unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), address as *mut u8, text.len()) };
        regions[i] = (derive(region, right::READ, 0, pages).unwrap(), derive(region, right::READ | right::WRITE, 0, pages).unwrap());
        address += pages * PAGE;
    }
    let mut event = recv(1);
    loop {
        let (mut reply, mut lend) = ([status::BAD_HANDLE, 0, 0], 0);
        if let Ok(Event::Message(m)) = event {
            if m.handle != 0 {
                let _ = close(m.handle);
            }
            // どのフォルダかはカーネルが付けたバッジで決まる。呼ぶ側は選べない
            let file = FILES.iter().position(|(folder, name, _)| *folder == m.badge & 0xFF && files::name(name) == [m.words[1], m.words[2]]);
            let write = m.words[0] == files::OPEN_WRITE;
            if let Some(i) = file {
                if m.badge & if write { files::WRITE } else { files::READ } == 0 {
                    reply[0] = status::DENIED;
                } else {
                    reply = [status::OK, FILES[i].2.len() as u32, 0];
                    lend = if write { regions[i].1 } else { regions[i].0 };
                }
            }
        }
        event = reply_recv(1, reply, lend);
    }
}
