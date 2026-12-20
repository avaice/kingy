// 前につないだ相手の覚え書き。次の握手で証明書の確認を省ける（TLS のセッション再開）
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use rustls::NamedGroup;
use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;

const MAX_HOSTS: usize = 32;
const MAX_TICKETS: usize = 8; // 1 つの相手につき（チケットは 1 回しか使えない）

struct Host {
    name: ServerName<'static>,
    group: Option<NamedGroup>,
    tls12: Option<Tls12ClientSessionValue>,
    tickets: VecDeque<Tls13ClientSessionValue>,
}

#[derive(Default)]
pub struct Sessions(UnsafeCell<Vec<Host>>); // 古い順
unsafe impl Send for Sessions {} // アプリは1つの流れでしか動かない
unsafe impl Sync for Sessions {}

impl core::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Sessions")
    }
}

impl Sessions {
    #[allow(clippy::mut_from_ref)]
    fn hosts(&self) -> &mut Vec<Host> {
        unsafe { &mut *self.0.get() }
    }

    fn find(&self, name: &ServerName<'_>) -> Option<&mut Host> {
        self.hosts().iter_mut().find(|host| host.name == *name)
    }

    fn entry(&self, name: ServerName<'static>) -> &mut Host {
        let hosts = self.hosts();
        let at = match hosts.iter().position(|host| host.name == name) {
            Some(at) => at,
            None => {
                if hosts.len() >= MAX_HOSTS {
                    hosts.remove(0);
                }
                hosts.push(Host { name, group: None, tls12: None, tickets: VecDeque::new() });
                hosts.len() - 1
            }
        };
        &mut hosts[at]
    }
}

impl ClientSessionStore for Sessions {
    fn set_kx_hint(&self, name: ServerName<'static>, group: NamedGroup) {
        self.entry(name).group = Some(group);
    }

    fn kx_hint(&self, name: &ServerName<'_>) -> Option<NamedGroup> {
        self.find(name)?.group
    }

    fn set_tls12_session(&self, name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.entry(name).tls12 = Some(value);
    }

    fn tls12_session(&self, name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        self.find(name)?.tls12.clone()
    }

    fn remove_tls12_session(&self, name: &ServerName<'static>) {
        if let Some(host) = self.find(name) {
            host.tls12 = None;
        }
    }

    fn insert_tls13_ticket(&self, name: ServerName<'static>, value: Tls13ClientSessionValue) {
        let tickets = &mut self.entry(name).tickets;
        if tickets.len() >= MAX_TICKETS {
            tickets.pop_front();
        }
        tickets.push_back(value);
    }

    fn take_tls13_ticket(&self, name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        self.find(name)?.tickets.pop_back()
    }
}
