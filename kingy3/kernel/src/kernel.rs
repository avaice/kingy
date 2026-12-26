//! プロセスと、カーネルの入口
use crate::caps::{CAPS, Cap, HANDLES, Kind};
use crate::cpu::{self, Fpu, Frame, PORT_BYTES, SYSCALL, TIMER};
use crate::ipc::{Endpoint, State};
use crate::memory::{self, Space};
use abi::{PAGE, USER_END, op, right, status};
use core::sync::atomic::{AtomicU32, Ordering};

/// 待っている間に届いた割り込み
static ARRIVED: AtomicU32 = AtomicU32::new(0);

const PROCESSES: usize = 16;
const ENDPOINTS: usize = 64;
const STACK_PAGES: u32 = 4;
/// 画面などの機器が使う番地。物理メモリより後ろ
const DEVICES: Cap = Cap { kind: Kind::Region, rights: right::ALL, a: 0xC000_0000, b: 0x3EC00, ..Cap::FREE };

include!(concat!(env!("OUT_DIR"), "/programs.rs"));

#[repr(C)]
pub struct Process {
    /// sysenter の入口がフレームの手前に少し積む
    spare: [u32; 4],
    pub frame: Frame,
    pub state: State,
    pub space: Space,
    pub handles: [u16; HANDLES],
    pub io: [u8; PORT_BYTES],
    pub has_io: bool,
    fpu: Fpu,
    /// 小数の計算をしたことがある
    uses_fpu: bool,
    pub dying: bool,
    pub since: u64,
    /// 呼び出しに使った権利と、一緒に渡す権利
    pub call_cap: usize,
    pub sending: u16,
    /// 返事をする相手
    pub caller: Option<usize>,
    /// 終わったときに通知するエンドポイントとビット（異常終了なら 16 ビット上）
    pub on_exit: Option<(usize, u32)>,
    exit_code: u32,
}

impl Process {
    const NEW: Process = Process {
        spare: [0; 4], frame: Frame::ZERO, state: State::Free, space: Space(0), handles: [0; HANDLES], io: [0xFF; PORT_BYTES],
        has_io: false, fpu: Fpu::CLEAN, uses_fpu: false, dying: false, since: 0, call_cap: 0, sending: 0, caller: None, on_exit: None, exit_code: 0,
    };
}

pub struct Kernel {
    pub processes: [Process; PROCESSES],
    pub caps: [Cap; CAPS],
    pub endpoints: [Endpoint; ENDPOINTS],
    pub regions: [(u32, u32); CAPS],
    pub irqs: [Option<(usize, u32)>; 16],
    pub current: usize,
    pub tick: u64,
    /// 取り上げたページが TLB に残っているかもしれない
    pub stale: bool,
    loaded: Space,
    /// レジスタに小数の計算の途中が残っているプロセス
    fpu_owner: Option<usize>,
    /// 終わったプロセスのページ表。別のページ表に移ってから空ける
    dead_spaces: [Option<Space>; PROCESSES],
    any_dead: bool,
}

pub static mut KERNEL: Kernel = Kernel {
    processes: [Process::NEW; PROCESSES],
    caps: [Cap::FREE; CAPS],
    endpoints: [Endpoint::NEW; ENDPOINTS],
    regions: [(0, 0); CAPS],
    irqs: [None; 16],
    current: 0,
    tick: 0,
    stale: false,
    loaded: Space(0),
    fpu_owner: None,
    dead_spaces: [None; PROCESSES],
    any_dead: false,
};

impl Kernel {
    pub fn ready(&mut self, process: usize) {
        self.tick += 1;
        self.processes[process].since = self.tick;
        self.processes[process].state = State::Ready;
    }

    /// 一番長く待っているプロセス。なければ割り込みを待つ
    pub fn pick(&mut self) -> usize {
        loop {
            let next = (0..PROCESSES)
                .filter(|&p| self.processes[p].state == State::Ready)
                .min_by_key(|&p| self.processes[p].since);
            if let Some(next) = next {
                return next;
            }
            unsafe { cpu::wait_interrupt() };
            // 0 はここでは届いていない印。割り込みは 32 番から
            let vector = ARRIVED.swap(0, Ordering::Relaxed);
            if vector != 0 {
                self.interrupt(vector);
            }
        }
    }

    pub fn resume(&mut self, process: usize) -> *mut Frame {
        self.current = process;
        self.switch_fpu(process);
        let p = &mut self.processes[process];
        let end = &raw mut p.frame as u32 + size_of::<Frame>() as u32;
        cpu::set_process(end, p.has_io.then_some(&p.io));
        if self.loaded != p.space || self.stale {
            self.loaded = p.space;
            self.stale = false;
            cpu::load_space(p.space.0);
        }
        &mut p.frame
    }

    /// 前のプロセスの値をレジスタに残さない
    fn switch_fpu(&mut self, process: usize) {
        let uses = self.processes[process].uses_fpu;
        if self.fpu_owner == uses.then_some(process) {
            return;
        }
        cpu::allow_fpu(true);
        if let Some(owner) = self.fpu_owner {
            self.processes[owner].fpu.save();
        }
        if uses { &self.processes[process].fpu } else { &Fpu::CLEAN }.load();
        cpu::allow_fpu(uses);
        self.fpu_owner = uses.then_some(process);
    }

    pub fn spawn(&mut self, program: usize, arg: u32) -> Result<usize, u32> {
        let id = self.processes.iter().position(|p| p.state == State::Free).ok_or(status::FULL)?;
        let space = Space::new().ok_or(status::FULL)?;
        let stack = memory::alloc(STACK_PAGES);
        let bottom = USER_END - (STACK_PAGES + 1) * PAGE;
        let entry = match stack {
            Some(stack) if space.map(bottom, stack, STACK_PAGES, true, true) => space.load(PROGRAMS[program]),
            Some(stack) => {
                memory::free(stack, STACK_PAGES);
                None
            }
            None => None,
        };
        let Some(entry) = entry else {
            space.destroy();
            return Err(status::FULL);
        };
        let frame = Frame { eip: entry, esp: bottom + STACK_PAGES * PAGE - 16, ebx: arg, ..Frame::ZERO };
        self.processes[id] = Process { frame, space, ..Process::NEW };
        self.ready(id);
        Ok(id)
    }

    fn spawn_call(&mut self, me: usize, handle: u32, on_exit: u32) -> Result<u32, u32> {
        let programs = self.caps[self.need(me, handle, Kind::Programs, right::READ)?];
        let f = self.processes[me].frame;
        if f.ebp >= programs.b {
            return Err(status::INVALID);
        }
        let on_exit = if on_exit == 0 {
            None
        } else {
            Some((self.caps[self.need(me, on_exit, Kind::Endpoint, right::RECV)?].a as usize, f.esi & 0xFFFF))
        };
        // 渡すハンドルは ebx に 8 ビットずつ。先に全部確かめる
        let mut lent = [0; 4];
        for (id, handle) in lent.iter_mut().zip(f.ebx.to_le_bytes()) {
            if handle != 0 {
                *id = self.find(me, handle as u32)?;
            }
        }
        let child = self.spawn((programs.a + f.ebp) as usize, f.edi)?;
        let mut result = Ok(0);
        for id in lent {
            if id != 0 && result.is_ok() {
                result = self.lend(id, child, 0);
            }
        }
        let cap = Cap { kind: Kind::Process, rights: right::ALL, a: child as u32, ..Cap::FREE };
        match result.and_then(|_| self.grant(me, cap)) {
            Ok(slot) => {
                self.processes[child].on_exit = on_exit;
                Ok(slot)
            }
            Err(e) => {
                self.kill(child, 0);
                Err(e)
            }
        }
    }

    /// 次の sweep で片付ける
    pub fn end(&mut self, process: usize, code: u32) {
        self.processes[process].exit_code = code;
        self.processes[process].dying = true;
    }

    fn kill(&mut self, process: usize, code: u32) {
        self.end(process, code);
        self.sweep();
    }

    /// 終わったプロセスを片付ける。渡していた権利は sweep がなくす
    pub fn reap(&mut self, process: usize) {
        if let State::Receiving(endpoint) = self.processes[process].state {
            self.endpoints[endpoint].receiver = None;
        }
        if let Some(caller) = self.processes[process].caller {
            self.processes[caller].call_cap = 0;
            self.finish(caller, status::PEER_DIED);
        }
        for p in self.processes.iter_mut().filter(|p| p.caller == Some(process)) {
            p.caller = None;
        }
        for cap in self.caps.iter_mut() {
            if cap.kind == Kind::Process && cap.a == process as u32 {
                cap.a = u32::MAX;
            }
            if cap.kind != Kind::Free && cap.owner == process {
                cap.doomed = true;
            }
        }
        let p = &mut self.processes[process];
        let (on_exit, failed) = (p.on_exit, p.exit_code != 0);
        p.dying = false;
        p.uses_fpu = false;
        p.state = State::Free;
        p.call_cap = 0;
        p.caller = None;
        // 今のページ表を消す前に、権利を片付けて別のプロセスに移る
        self.dead_spaces[process] = Some(p.space);
        self.any_dead = true;
        if let Some((endpoint, bits)) = on_exit {
            self.notify(endpoint, if failed { bits << 16 } else { bits });
        }
    }

    fn syscall(&mut self, me: usize) -> usize {
        let f = self.processes[me].frame;
        let (handle, extra) = (f.eax >> 8 & 0xFF, f.eax >> 16 & 0xFF);
        let result = match f.eax & 0xFF {
            op::CALL => match self.call(me, handle, extra) {
                Ok(next) => return next,
                Err(e) => Err(e),
            },
            op::REPLY_RECV => match self.reply_recv(me, handle, extra) {
                Ok(next) => return next,
                Err(e) => Err(e),
            },
            op::NOTIFY => self.find(me, handle).and_then(|id| {
                let cap = self.caps[id];
                match cap.kind {
                    _ if cap.rights & right::NOTIFY == 0 => return Err(status::DENIED),
                    // バッジ付きなら、ほかの送り手のふりができないよう、ビットはバッジで決まる
                    Kind::Endpoint => self.notify(cap.a as usize, if cap.badge == 0 { f.ebx } else { 1 << (cap.badge & 31) }),
                    Kind::Irqs if cap.attached != 0 => cpu::mask_irq(cap.a, false),
                    _ => return Err(status::INVALID),
                }
                Ok(0)
            }),
            op::DERIVE => self.derive(me, handle, f.ebx, f.esi, f.edi),
            op::REVOKE => self.find(me, handle).map(|id| {
                self.caps.iter_mut().filter(|c| c.kind != Kind::Free && (c.parent == id || c.via == id)).for_each(|c| c.doomed = true);
                self.sweep();
                0
            }),
            op::CLOSE => self.find(me, handle).map(|id| {
                self.caps[id].doomed = true;
                self.sweep();
                0
            }),
            op::ATTACH => self.attach(me, handle, f.ebx, f.esi).map(|_| 0),
            op::CREATE => self.create(me, handle, f.ebx, f.esi),
            op::SPAWN => self.spawn_call(me, handle, extra),
            op::EXIT => {
                self.kill(me, f.ebx);
                return self.pick();
            }
            _ => Err(status::INVALID),
        };
        // 自分の権利を取り上げて、自分が終わることがある
        if self.processes[me].state == State::Free {
            return self.pick();
        }
        self.processes[me].frame.eax = match result {
            Ok(handle) => status::OK | handle << 16,
            Err(e) => e,
        };
        me
    }

    fn interrupt(&mut self, vector: u32) {
        let irq = vector - TIMER;
        if irq != 0 {
            // ドライバが NOTIFY で受け付けるまで止める
            cpu::mask_irq(irq, true);
        }
        cpu::end_irq(irq);
        if let Some((endpoint, bits)) = self.irqs[irq as usize] {
            self.notify(endpoint, bits);
        }
    }

    fn trap(&mut self) -> *mut Frame {
        let me = self.current;
        let f = self.processes[me].frame;
        let next = match f.vector {
            SYSCALL => self.syscall(me),
            v if v >= TIMER => {
                self.interrupt(v);
                self.ready(me);
                self.pick()
            }
            7 if !self.processes[me].uses_fpu => {
                self.processes[me].uses_fpu = true;
                me
            }
            v => {
                crate::log!("process {me} killed: vector {v} error {:#x} eip {:#x} address {:#x}", f.error, f.eip, cpu::fault_address());
                self.kill(me, u32::MAX);
                self.pick()
            }
        };
        let frame = self.resume(next);
        if core::mem::take(&mut self.any_dead) {
            self.dead_spaces.iter_mut().filter_map(Option::take).for_each(Space::destroy);
        }
        frame
    }
}

#[unsafe(no_mangle)]
extern "C" fn trap(_: *mut Frame) -> *mut Frame {
    unsafe { (*&raw mut KERNEL).trap() }
}

/// 割り込みを待っている間（wait_interrupt）の割り込み
#[unsafe(no_mangle)]
extern "C" fn kernel_trap(frame: &Frame) {
    if frame.vector < TIMER {
        panic!("vector {} error {:#x} eip {:#x} address {:#x}", frame.vector, frame.error, frame.eip, cpu::fault_address());
    }
    ARRIVED.store(frame.vector, Ordering::Relaxed);
}

pub fn start() -> *mut Frame {
    let kernel = unsafe { &mut *&raw mut KERNEL };
    let init = kernel.spawn(0, 0).expect("init");
    cpu::enable_paging(kernel.processes[init].space.0);
    let cap = |kind, b| Cap { kind, rights: right::ALL, b, ..Cap::FREE };
    for cap in [cap(Kind::Memory, 0), cap(Kind::Ports, cpu::PORTS as u32), cap(Kind::Irqs, 16), cap(Kind::Programs, PROGRAMS.len() as u32), DEVICES] {
        kernel.grant(init, cap).unwrap();
    }
    crate::log!("free pages {}", memory::free_pages());
    kernel.resume(init)
}
