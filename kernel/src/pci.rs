// PCI: マザーボードにつながっている機器を探す
pub use driver::Pci;

// class が一致する機器ごとに f を呼ぶ。f が Some を返したらそこで終わる
pub fn find<T>(class: u32, mut f: impl FnMut(Pci) -> Option<T>) -> Option<T> {
    scan(|pci| if pci.class() == class { f(pci) } else { None })
}

// つながっている機器ごとに f を呼ぶ。f が Some を返したらそこで終わる
pub fn scan<T>(mut f: impl FnMut(Pci) -> Option<T>) -> Option<T> {
    for bus in 0..=255 {
        for device in 0..32 {
            let first = Pci::new(bus, device, 0);
            if first.vendor() == 0xFFFF {
                continue; // 何もつながっていない
            }
            let functions = if first.read(0x0C) & (0x80 << 16) != 0 { 8 } else { 1 }; // 1つの機器が複数の機能を持つことがある
            for function in 0..functions {
                let pci = Pci::new(bus, device, function);
                if pci.vendor() != 0xFFFF {
                    if let Some(result) = f(pci) {
                        return Some(result);
                    }
                }
            }
        }
    }
    None
}
