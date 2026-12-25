// 専用 Worker。スクリプトは別の Vm（文書のない Page）で動かし、知らせは文字にして渡す
use crate::live::{now_ms, start_fetch};
use crate::net::{Delivery, Streams};
use crate::websocket::Wires;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use i3engine_js::Vm;
use web::frames::{PARENT, Packet};
use web::net::NetRequest;

const MAX_WORKERS: usize = 16;
const HEAP: usize = 128 << 20; // 番地だけなので、使うまでメモリは要らない

// 親から Worker への頼み
pub enum Op {
    Start { id: u32, url: String, module: bool, name: String, source: Option<String>, context: web::security::Context },
    Post(u32, String),
    End(u32),
    Packet(u32, Packet),
}

// Worker の Embedder と、tick で分け合うもの
#[derive(Default)]
struct Shared {
    streams: Option<Streams>,
    wires: Wires,
    up: Vec<String>,
    ports: Vec<Packet>,
    errors: Vec<(String, String, u32, u32)>,
    console: Vec<(u8, String)>,
    closed: bool,
}

struct Host {
    shared: Rc<RefCell<Shared>>,
}

impl web::Embedder for Host {
    fn code_cache(&mut self) -> Option<Rc<web::CodeCache>> {
        Some(crate::live::code_cache())
    }

    fn console(&mut self, level: u8, message: &str) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            if shared.console.len() < 256 {
                shared.console.push((level, String::from(message)));
            }
        }
    }

    fn now(&mut self) -> f64 {
        now_ms()
    }

    fn fetch(&mut self, id: u32, req: &NetRequest) {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return };
        start_fetch(shared.streams.get_or_insert_with(Streams::new), id, req);
    }

    fn abort(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            if let Some(streams) = shared.streams.as_mut() {
                streams.abort(id);
            }
        }
    }

    fn has_sockets(&mut self) -> bool {
        true
    }

    fn socket_open(&mut self, id: u32, url: &web::url::Url, client: &web::security::Client) -> bool {
        self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.wires.open(id, url, client))
    }

    fn socket_room(&mut self, id: u32, len: usize) -> bool {
        self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.wires.room(id, len))
    }

    fn socket_send(&mut self, id: u32, data: Vec<u8>) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.send(id, data);
        }
    }

    fn socket_close(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.close(id);
        }
    }

    fn socket_cookies(&mut self, id: u32, cookies: &[String]) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.store_cookies(id, cookies);
        }
    }

    fn environment(&mut self) -> web::location::Environment {
        web::location::Environment {
            language: String::from(if kingy::language() == kingy::Language::Japanese { "ja-JP" } else { "en-US" }),
            ..web::location::Environment::default()
        }
    }

    fn random(&mut self) -> u64 {
        crate::live::random_seed()
    }

    fn has_frames(&mut self) -> bool {
        false
    }

    fn frame_post(&mut self, to: u32, packet: Packet) {
        if to == PARENT {
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                shared.ports.push(packet);
            }
        }
    }

    fn worker_up(&mut self, data: &str) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.up.push(String::from(data));
        }
    }

    fn worker_error(&mut self, message: &str, file: &str, line: u32, col: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.errors.push((String::from(message), String::from(file), line, col));
        }
    }

    fn worker_close(&mut self) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.closed = true;
        }
    }
}

struct Worker {
    id: u32,
    vm: Box<Vm>,           // page より先に捨てる
    _page: Box<web::Page>,
    shared: Rc<RefCell<Shared>>,
}

#[derive(Default)]
pub struct Workers {
    list: Vec<Worker>,
}

impl Workers {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn apply(&mut self, op: Op) {
        match op {
            Op::Start { id, url, module, name, source, context } => {
                if self.list.len() >= MAX_WORKERS {
                    return;
                }
                let shared = Rc::new(RefCell::new(Shared::default()));
                let mut vm = Vm::new(HEAP);
                vm.set_discard(|p, n| {
                    kingy::discard(p as usize, n);
                });
                let page = web::Page::new(&mut vm, engine::parse(b""), Box::new(Host { shared: shared.clone() }));
                web::Page::set_url(&mut vm, &url);
                web::Page::set_security(&mut vm, context);
                web::workers::enter(&mut vm, &name, &url, module, source.as_deref());
                self.list.push(Worker { id, vm, _page: page, shared });
            }
            Op::Post(id, data) => {
                if let Some(w) = self.list.iter_mut().find(|w| w.id == id) {
                    web::workers::deliver(&mut w.vm, &data);
                }
            }
            Op::Packet(id, packet) => {
                if let Some(w) = self.list.iter_mut().find(|w| w.id == id) {
                    web::frames::message(&mut w.vm, None, &packet);
                }
            }
            Op::End(id) => self.list.retain(|w| w.id != id),
        }
    }

    // 次に tick が要るまでの時間（ms）
    pub fn rest(&self) -> f64 {
        let now = now_ms();
        self.list.iter().fold(f64::INFINITY, |rest, w| {
            let timer = web::Page::next_deadline(&w.vm).map_or(f64::INFINITY, |due| due - now);
            let net = w.shared.borrow().streams.as_ref().map_or(f64::INFINITY, Streams::rest);
            rest.min(timer).min(net)
        })
    }

    // 時間を進める。親へ渡すもの（知らせ・エラー・console）は返す
    pub fn tick(&mut self, parent: &mut Vm) -> Vec<(u8, String)> {
        let mut console = Vec::new();
        let mut gone = Vec::new();
        for w in &mut self.list {
            let deliveries = {
                let mut shared = w.shared.borrow_mut();
                shared.streams.as_mut().map(|s| s.poll()).unwrap_or_default()
            };
            for (id, delivery) in deliveries {
                match delivery {
                    Delivery::Head { status, text, headers, url, tainting, .. } => web::net::net_response(&mut w.vm, id, status, &text, &headers, &url, tainting),
                    Delivery::Data(bytes) => web::net::net_data(&mut w.vm, id, &bytes),
                    Delivery::Done(error) => web::net::net_done(&mut w.vm, id, error.as_deref()),
                }
            }
            let events = w.shared.borrow_mut().wires.poll();
            crate::websocket::deliver(&mut w.vm, events);
            web::Page::run_timers(&mut w.vm);
            let (up, errors, logs, closed, ports) = {
                let mut shared = w.shared.borrow_mut();
                (core::mem::take(&mut shared.up), core::mem::take(&mut shared.errors), core::mem::take(&mut shared.console), shared.closed, core::mem::take(&mut shared.ports))
            };
            for packet in ports {
                web::frames::message_worker(parent, w.id, &packet);
            }
            for data in up {
                web::workers::message(parent, w.id, &data);
            }
            for (message, file, line, col) in errors {
                web::workers::error(parent, w.id, &message, &file, line, col);
            }
            console.extend(logs);
            if closed {
                gone.push(w.id);
            }
        }
        self.list.retain(|w| !gone.contains(&w.id));
        console
    }
}
