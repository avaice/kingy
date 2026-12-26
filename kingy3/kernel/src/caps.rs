//! 権利の表。アプリはハンドル（自分の表の番号）でしか指せない
use crate::cpu;
use crate::ipc::State;
use crate::kernel::Kernel;
use crate::memory;
use abi::{PAGE, right, status};

pub const CAPS: usize = 512;
/// 1 つのプロセスが持てるハンドルの数（0 は「なし」）
pub const HANDLES: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Free,
    /// 共有メモリと子プロセスのメモリを作れる
    Memory,
    /// a = エンドポイント
    Endpoint,
    /// a = 先頭の番地、b = ページ数、badge = 共有メモリの番号。0 なら機器の番地
    Region,
    /// a = 先頭、b = 個数
    Ports,
    Irqs,
    Programs,
    /// a = プロセス。もとのハンドルを捨てると、プロセスも終わる
    Process,
}

#[derive(Clone, Copy)]
pub struct Cap {
    pub kind: Kind,
    pub rights: u32,
    pub a: u32,
    pub b: u32,
    pub badge: u32,
    pub owner: usize,
    pub slot: usize,
    /// もとになった権利。なくなると、これもなくなる
    pub parent: usize,
    /// 返事で受け取ったときに、呼び出しに使った権利。なくなると、これもなくなる
    pub via: usize,
    /// ATTACH した番地など。0 はまだ
    pub attached: u32,
    pub doomed: bool,
}

impl Cap {
    pub const FREE: Cap = Cap {
        kind: Kind::Free, rights: 0, a: 0, b: 0, badge: 0, owner: 0, slot: 0, parent: 0, via: 0, attached: 0, doomed: false,
    };
}

impl Kernel {
    pub fn find(&self, process: usize, handle: u32) -> Result<usize, u32> {
        match self.processes[process].handles.get(handle as usize) {
            Some(&id) if id != 0 => Ok(id as usize),
            _ => Err(status::BAD_HANDLE),
        }
    }

    pub fn need(&self, process: usize, handle: u32, kind: Kind, rights: u32) -> Result<usize, u32> {
        let id = self.find(process, handle)?;
        let cap = &self.caps[id];
        if cap.kind != kind {
            return Err(status::INVALID);
        }
        if cap.rights & rights != rights { Err(status::DENIED) } else { Ok(id) }
    }

    /// 権利を process に持たせ、ハンドルを返す
    pub fn grant(&mut self, process: usize, cap: Cap) -> Result<u32, u32> {
        let id = (1..CAPS).find(|&i| self.caps[i].kind == Kind::Free).ok_or(status::FULL)?;
        let slot = (1..HANDLES).find(|&i| self.processes[process].handles[i] == 0).ok_or(status::FULL)?;
        self.caps[id] = Cap { owner: process, slot, attached: 0, doomed: false, ..cap };
        self.processes[process].handles[slot] = id as u16;
        Ok(slot as u32)
    }

    /// 同じ権利を相手に渡す。渡した側はいつでも取り上げられる
    pub fn lend(&mut self, id: usize, to: usize, via: usize) -> Result<u32, u32> {
        self.grant(to, Cap { parent: id, via, ..self.caps[id] })
    }

    pub fn derive(&mut self, process: usize, handle: u32, rights: u32, x: u32, y: u32) -> Result<u32, u32> {
        let id = self.find(process, handle)?;
        let mut cap = Cap { parent: id, via: 0, ..self.caps[id] };
        if rights & !cap.rights != 0 {
            return Err(status::DENIED);
        }
        cap.rights = rights;
        match cap.kind {
            // x = バッジ。一度付けたら変えられない
            Kind::Endpoint if x != 0 => {
                if cap.badge != 0 {
                    return Err(status::DENIED);
                }
                cap.badge = x;
            }
            Kind::Endpoint => {}
            // x = 先頭からの位置、y = 個数
            Kind::Region | Kind::Ports | Kind::Irqs | Kind::Programs => {
                if y == 0 || x.checked_add(y).is_none_or(|end| end > cap.b) {
                    return Err(status::INVALID);
                }
                cap.a += if cap.kind == Kind::Region { x * PAGE } else { x };
                cap.b = y;
            }
            _ => return Err(status::INVALID),
        }
        self.grant(process, cap)
    }

    /// x = 番地（共有メモリ）か、通知を受けるエンドポイントのハンドル（割り込み）
    pub fn attach(&mut self, process: usize, handle: u32, x: u32, bits: u32) -> Result<(), u32> {
        let id = self.find(process, handle)?;
        let cap = self.caps[id];
        if cap.attached != 0 {
            return Err(status::INVALID);
        }
        match cap.kind {
            Kind::Region => {
                if cap.rights & right::READ == 0 {
                    return Err(status::DENIED);
                }
                let write = cap.rights & right::WRITE != 0;
                if !self.processes[process].space.map(x, cap.a, cap.b, write, false) {
                    return Err(status::INVALID);
                }
                self.caps[id].attached = x;
            }
            Kind::Ports => {
                let end = cap.a + cap.b;
                let p = &mut self.processes[process];
                if end > 8 * p.io.len() as u32 {
                    return Err(status::INVALID);
                }
                (cap.a..end).for_each(|port| p.io[port as usize / 8] &= !(1 << (port % 8)));
                p.has_io = true;
                self.caps[id].attached = 1;
            }
            Kind::Irqs => {
                let endpoint = self.caps[self.need(process, x, Kind::Endpoint, right::RECV)?].a;
                // 0 番はカーネルのタイマー、2 番は 2 つめのコントローラー
                if cap.b != 1 || matches!(cap.a, 0 | 2) || self.irqs[cap.a as usize].is_some() {
                    return Err(status::INVALID);
                }
                self.irqs[cap.a as usize] = Some((endpoint as usize, bits));
                self.caps[id].attached = 1;
                cpu::mask_irq(cap.a, false);
            }
            _ => return Err(status::INVALID),
        }
        Ok(())
    }

    pub fn create(&mut self, process: usize, handle: u32, kind: u32, pages: u32) -> Result<u32, u32> {
        let parent = self.need(process, handle, Kind::Memory, right::WRITE)?;
        let base = Cap { rights: right::ALL, parent, ..Cap::FREE };
        match kind {
            abi::REGION => {
                let id = (1..CAPS as u32)
                    .find(|&n| !self.caps.iter().any(|c| c.kind == Kind::Region && c.badge == n))
                    .ok_or(status::FULL)?;
                let address = memory::alloc(pages).ok_or(status::FULL)?;
                self.grant(process, Cap { kind: Kind::Region, a: address, b: pages, badge: id, ..base })
                    .inspect_err(|_| memory::free(address, pages))
                    .inspect(|_| self.regions[id as usize] = (address, pages))
            }
            abi::ENDPOINT => {
                let id = self.endpoints.iter().position(|e| !e.live).ok_or(status::FULL)?;
                let slot = self.grant(process, Cap { kind: Kind::Endpoint, a: id as u32, ..base })?;
                self.endpoints[id] = crate::ipc::Endpoint { live: true, ..crate::ipc::Endpoint::NEW };
                Ok(slot)
            }
            _ => Err(status::INVALID),
        }
    }

    /// 印を付けた権利と、そこから作られた権利をすべてなくす
    pub fn sweep(&mut self) {
        loop {
            let mut again = true;
            while again {
                again = false;
                for id in 1..CAPS {
                    let c = self.caps[id];
                    if c.kind != Kind::Free && !c.doomed && (self.caps[c.parent].doomed || self.caps[c.via].doomed) {
                        self.caps[id].doomed = true;
                        again = true;
                    }
                }
            }
            let mut any = false;
            // 子を探す目印なので、全部片付けるまで表から消さない
            for id in 1..CAPS {
                if self.caps[id].doomed {
                    self.release(id);
                    any = true;
                }
            }
            for process in 0..self.processes.len() {
                if self.processes[process].dying {
                    self.reap(process);
                    any = true;
                }
            }
            if !any {
                return;
            }
        }
    }

    fn release(&mut self, id: usize) {
        let cap = self.caps[id];
        self.caps[id] = Cap::FREE;
        self.processes[cap.owner].handles[cap.slot] = 0;
        // この権利で送った、まだ届いていない呼び出しは失敗にする
        for p in 0..self.processes.len() {
            if self.processes[p].sending as usize == id {
                self.processes[p].sending = 0;
            }
            if self.processes[p].call_cap == id {
                self.processes[p].call_cap = 0;
                if matches!(self.processes[p].state, State::Queued(_)) {
                    self.finish(p, status::BAD_HANDLE);
                }
            }
        }
        match cap.kind {
            Kind::Region => {
                if cap.attached != 0 {
                    self.processes[cap.owner].space.unmap(cap.attached, cap.b);
                    self.stale = true;
                }
                if cap.badge != 0 && !self.caps.iter().any(|c| c.kind == Kind::Region && c.badge == cap.badge) {
                    let (address, pages) = self.regions[cap.badge as usize];
                    memory::free(address, pages);
                }
            }
            Kind::Ports if cap.attached != 0 => {
                let p = &mut self.processes[cap.owner];
                (cap.a..cap.a + cap.b).for_each(|port| p.io[port as usize / 8] |= 1 << (port % 8));
            }
            Kind::Irqs if cap.attached != 0 => {
                cpu::mask_irq(cap.a, true);
                self.irqs[cap.a as usize] = None;
            }
            Kind::Process if cap.parent == 0 && cap.a != u32::MAX => self.end(cap.a as usize, u32::MAX),
            Kind::Endpoint => self.check_endpoint(cap.a as usize),
            _ => {}
        }
    }
}
