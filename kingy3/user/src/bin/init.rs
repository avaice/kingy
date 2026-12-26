//! 最初のプロセス。サービスを起動して権利を配り、試作の確認を順に行う
#![no_std]
#![no_main]

use user::*;

const DIED: u32 = 1;
const LOG_AREA: u32 = 1;
/// QEMU の isa-debug-exit
const RESULT: u16 = 0xF4;

struct Init {
    events: Handle,
    log: Handle,
    failed: bool,
}

impl Init {
    fn check(&mut self, name: &str, ok: bool) {
        say!(self.log, "{} {name}", if ok { "ok  " } else { "FAIL" });
        self.failed |= !ok;
    }

    /// 子が終わるまで、来た呼び出しに answer で返事をする。正常に終わったら true
    fn wait(&self, bits: u32, mut answer: impl FnMut()) -> bool {
        let mut event = recv(self.events);
        loop {
            match event {
                Ok(Event::Notice(n)) if n & (bits | bits << 16) != 0 => return n & bits != 0,
                Ok(Event::Message(_)) => {
                    answer();
                    event = reply_recv(self.events, [0; 3], 0);
                }
                _ => event = recv(self.events),
            }
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    let programs = |n| derive(boot::PROGRAMS, right::READ, n, 1).unwrap();
    let endpoint = || create(boot::MEMORY, ENDPOINT, 0).unwrap();

    let serial = endpoint();
    let serial_in = derive(serial, right::RECV | right::SEND, 0, 0).unwrap();
    let serial_ports = derive(boot::PORTS, right::READ, 0x3F8, 8).unwrap();
    let serial_irq = derive(boot::IRQS, right::READ | right::NOTIFY, 4, 1).unwrap();
    let events = endpoint();
    let uart = programs(program::UART);
    let start_uart = || spawn(uart, 0, 0, [serial_in, serial_ports, serial_irq, 0], events, DIED).unwrap();
    let driver = start_uart();

    let mut init = Init { events, log: derive(serial, right::SEND, LOG_AREA, 0).unwrap(), failed: false };
    let log = init.log;
    say!(log, "Kingy3");
    init.check("driver outside the kernel, with an interrupt", true);

    let folders = endpoint();
    let folders_in = derive(folders, right::RECV, 0, 0).unwrap();
    spawn(programs(program::FILES), 0, 0, [folders_in, boot::MEMORY, 0, 0], 0, 0).unwrap();
    let control = derive(events, right::SEND, 9, 0).unwrap();
    let app = programs(program::APP);

    let memo = derive(folders, right::SEND, 1 | files::READ, 0).unwrap();
    let _app = spawn(app, 0, 0, [log, memo, control, 0], events, 2).unwrap();
    let ok = init.wait(2, || revoke(memo).unwrap());
    init.check("folder handle: read only, one folder, revoked", ok);

    let _app = spawn(app, 0, 1, [log, memo, control, 0], events, 2).unwrap();
    let ok = !init.wait(2, || revoke(memo).unwrap());
    init.check("open file is unmapped with its folder", ok);

    // ドライバを終わらせて起動し直す。アプリの持つハンドルはそのまま使える
    close(driver).unwrap();
    init.wait(DIED, || ());
    start_uart();
    init.check("driver restarted, same handle", true);

    let region = create(boot::MEMORY, REGION, 1).unwrap();
    let region = derive(region, right::READ, 0, 1).unwrap();
    let bell = derive(events, right::NOTIFY, 5, 0).unwrap();
    let attack = programs(program::ATTACK);
    for (n, name) in [
        "read kernel memory", "write kernel memory", "jump into the kernel", "use another driver's port", "reset the machine",
        "disable interrupts", "change the page table", "write its own code", "write read-only memory", "guess handles",
        "gain rights", "enter the kernel with TF and NT", "use the FPU", "overflow the stack",
    ].iter().enumerate() {
        let child = spawn(attack, 0, n as u32, [bell, region, 0, 0], events, 4).unwrap();
        let blocked = !init.wait(4, || ());
        let _ = close(child);
        init.check(name, blocked);
    }
    let spinner = spawn(attack, 0, 99, [bell, region, 0, 0], events, 4).unwrap();
    init.check("endless loop does not stop others", true);
    close(spinner).unwrap();
    init.check("endless loop killed", !init.wait(4, || ()));

    let echo = endpoint();
    let bench = programs(program::BENCH);
    spawn(bench, 0, 0, [echo, 0, 0, 0], 0, 0).unwrap();
    spawn(bench, 0, 1, [log, echo, 0, 0], events, 8).unwrap();
    let ok = init.wait(8, || ());
    init.check("bench", ok);

    say!(log, "{}", if init.failed { "status: failed" } else { "status: ok" });
    attach(derive(boot::PORTS, right::READ, RESULT as u32, 1).unwrap(), 0, 0).unwrap();
    outb(RESULT, init.failed as u8);
    exit(0)
}
