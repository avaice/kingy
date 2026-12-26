//! メッセージと通知
use crate::caps::Kind;
use crate::kernel::Kernel;
use abi::{right, status};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Free,
    Ready,
    /// 相手が受け取るのを待つ
    Queued(usize),
    /// 返事を待つ
    Waiting,
    Receiving(usize),
}

#[derive(Clone, Copy)]
pub struct Endpoint {
    pub live: bool,
    /// 届いていない通知
    pub pending: u32,
    /// 受け取るのを待つプロセス
    pub receiver: Option<usize>,
}

impl Endpoint {
    pub const NEW: Endpoint = Endpoint { live: false, pending: 0, receiver: None };
}

impl Kernel {
    /// 呼び出しを結果だけで終わらせる
    pub fn finish(&mut self, process: usize, status: u32) {
        self.processes[process].frame.eax = status;
        self.ready(process);
    }

    fn deliver(&mut self, from: usize, to: usize) {
        let via = self.processes[from].call_cap;
        let mut eax = status::OK;
        let lent = self.processes[from].sending as usize;
        if lent != 0 {
            if let Ok(slot) = self.lend(lent, to, 0) {
                eax |= slot << 16;
            }
        }
        let f = self.processes[from].frame;
        let t = &mut self.processes[to];
        (t.frame.eax, t.frame.ebx, t.frame.esi, t.frame.edi) = (eax, f.ebx, f.esi, f.edi);
        t.frame.ebp = self.caps[via].badge;
        t.caller = Some(from);
        self.processes[from].state = State::Waiting;
    }

    fn deliver_notice(&mut self, endpoint: usize, to: usize) {
        let bits = core::mem::take(&mut self.endpoints[endpoint].pending);
        let frame = &mut self.processes[to].frame;
        (frame.eax, frame.ebp) = (status::NOTIFIED, bits);
    }

    /// 次に動かすプロセスを返す
    pub fn call(&mut self, me: usize, handle: u32, lend: u32) -> Result<usize, u32> {
        let id = self.need(me, handle, Kind::Endpoint, right::SEND)?;
        let lent = if lend == 0 { 0 } else { self.find(me, lend)? };
        let endpoint = self.caps[id].a as usize;
        let p = &mut self.processes[me];
        (p.call_cap, p.sending) = (id, lent as u16);
        match self.endpoints[endpoint].receiver.take() {
            Some(server) => {
                self.deliver(me, server);
                self.processes[server].state = State::Ready;
                Ok(server)
            }
            None => {
                self.tick += 1;
                self.processes[me].since = self.tick;
                self.processes[me].state = State::Queued(endpoint);
                Ok(self.pick())
            }
        }
    }

    /// 前の呼び出しに返事をして、次を待つ
    pub fn reply_recv(&mut self, me: usize, handle: u32, lend: u32) -> Result<usize, u32> {
        let id = self.need(me, handle, Kind::Endpoint, right::RECV)?;
        let lent = if lend == 0 { 0 } else { self.find(me, lend)? };
        let endpoint = self.caps[id].a as usize;
        if self.endpoints[endpoint].receiver.is_some() {
            return Err(status::INVALID);
        }
        let f = self.processes[me].frame;
        let caller = self.processes[me].caller.take();
        if let Some(caller) = caller {
            let via = self.processes[caller].call_cap;
            let mut eax = status::OK;
            // 呼び出しに使った権利が取り上げられていたら、何も渡さない
            if lent != 0 && via != 0 {
                if let Ok(slot) = self.lend(lent, caller, via) {
                    eax |= slot << 16;
                }
            }
            let c = &mut self.processes[caller];
            (c.frame.eax, c.frame.ebx, c.frame.esi, c.frame.edi, c.frame.ebp) = (eax, f.ebx, f.esi, f.edi, 0);
            c.call_cap = 0;
            c.state = State::Ready;
        }
        let queued = (0..self.processes.len())
            .filter(|&p| self.processes[p].state == State::Queued(endpoint))
            .min_by_key(|&p| self.processes[p].since);
        if self.endpoints[endpoint].pending != 0 {
            self.deliver_notice(endpoint, me);
        } else if let Some(next) = queued {
            self.deliver(next, me);
        } else {
            self.endpoints[endpoint].receiver = Some(me);
            self.processes[me].state = State::Receiving(endpoint);
            if let Some(caller) = caller {
                return Ok(caller);
            }
            return Ok(self.pick());
        }
        if let Some(caller) = caller {
            self.ready(caller);
        }
        Ok(me)
    }

    pub fn notify(&mut self, endpoint: usize, bits: u32) {
        self.endpoints[endpoint].pending |= bits;
        if bits != 0 {
            if let Some(receiver) = self.endpoints[endpoint].receiver.take() {
                self.deliver_notice(endpoint, receiver);
                self.ready(receiver);
            }
        }
    }

    /// 受け取れる人がいなくなったら、待っている呼び出しを終わらせる
    pub fn check_endpoint(&mut self, endpoint: usize) {
        let holds = |c: &crate::caps::Cap, rights| c.kind == Kind::Endpoint && c.a as usize == endpoint && c.rights & rights == rights;
        if !self.caps.iter().any(|c| holds(c, right::RECV)) {
            for p in 0..self.processes.len() {
                if self.processes[p].state == State::Queued(endpoint) {
                    self.processes[p].call_cap = 0;
                    self.finish(p, status::PEER_DIED);
                }
            }
        }
        // 受け取る権利を取り上げられた
        if let Some(receiver) = self.endpoints[endpoint].receiver {
            if !self.caps.iter().any(|c| holds(c, right::RECV) && c.owner == receiver) {
                self.endpoints[endpoint].receiver = None;
                self.finish(receiver, status::BAD_HANDLE);
            }
        }
        if !self.caps.iter().any(|c| holds(c, 0)) {
            self.endpoints[endpoint] = Endpoint::NEW;
            self.irqs.iter_mut().filter(|i| i.is_some_and(|(e, _)| e == endpoint)).for_each(|i| *i = None);
            self.processes.iter_mut().filter(|p| p.on_exit.is_some_and(|(e, _)| e == endpoint)).for_each(|p| p.on_exit = None);
        }
    }
}
