// 内蔵のディスク（SATA と NVMe）。つながり方の違いをここで吸収する
use crate::{ahci::{self, Ahci}, log::{self, Part}, nvme::{self, Nvme}, pci::{self, Pci}};

pub enum Internal {
    Ahci(Ahci),
    Nvme(Nvme),
}

// boot 以外のコントローラにつながっているディスクを順に開いて f に渡す。f が false を返したらそこで終わる
pub fn open_all(boot: Option<Pci>, mut f: impl FnMut(Pci, Internal) -> bool) {
    let mut more = true;
    pci::scan(|pci| {
        let class = pci.class();
        if Some(pci) == boot {
            return None;
        }
        if class == ahci::PCI_CLASS {
            ahci::open_ports(pci, |ahci| {
                more = f(pci, Internal::Ahci(ahci));
                more
            });
        } else if nvme::PCI_CLASSES.contains(&class) {
            if let Some(nvme) = Nvme::open(pci) {
                more = f(pci, Internal::Nvme(nvme));
            }
        }
        (!more).then_some(())
    });
}

impl Internal {
    pub fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), &'static [u8]> {
        match self {
            Internal::Ahci(ahci) => ahci.read(lba, buf),
            Internal::Nvme(nvme) => nvme.read(lba, buf),
        }
    }

    pub fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), &'static [u8]> {
        match self {
            Internal::Ahci(ahci) => ahci.write(lba, buf),
            Internal::Nvme(nvme) => nvme.write(lba, buf),
        }
    }

    pub fn sync(&mut self) -> Result<(), &'static [u8]> {
        match self {
            Internal::Ahci(ahci) => ahci.sync(),
            Internal::Nvme(nvme) => nvme.sync(),
        }
    }

    // 電源を切る前に呼ぶ
    pub fn shutdown(&mut self) {
        if let Internal::Nvme(nvme) = self {
            nvme.shutdown();
        }
    }

    pub fn close(self) {
        match self {
            Internal::Ahci(ahci) => ahci.close(),
            Internal::Nvme(nvme) => nvme.close(),
        }
    }

    // 大きさ（512 バイト単位）
    pub fn sectors(&self) -> u64 {
        match self {
            Internal::Ahci(ahci) => ahci.sectors,
            Internal::Nvme(nvme) => nvme.sectors,
        }
    }

    // ディスクの 1 ブロックが 512 バイトのセクタ何個分か。GPT の位置はブロック単位で書かれている
    pub fn unit(&self) -> u64 {
        match self {
            Internal::Ahci(_) => 1,
            Internal::Nvme(nvme) => nvme.unit(),
        }
    }

    // 型番（後ろは空白）
    #[cfg(feature = "installer")]
    pub fn model(&self) -> &[u8; 40] {
        match self {
            Internal::Ahci(ahci) => &ahci.model,
            Internal::Nvme(nvme) => &nvme.model,
        }
    }

    pub fn name(&self) -> &'static [u8] {
        match self {
            Internal::Ahci(_) => b"AHCI (SATA)",
            Internal::Nvme(_) => b"NVMe",
        }
    }

    // 「ahci: disk on port 0」のように、どのディスクかをログに書く
    pub fn log(&self, what: &[u8]) {
        let (kind, place, number) = match self {
            Internal::Ahci(ahci) => (&b"ahci: "[..], &b" on port "[..], ahci.index as u64),
            Internal::Nvme(nvme) => (&b"nvme: "[..], &b" on namespace "[..], nvme.namespace as u64),
        };
        log::line(&[Part::Text(kind), Part::Text(what), Part::Text(place), Part::Number(number), Part::Text(b" sectors "), Part::Number(self.sectors())]);
    }
}
