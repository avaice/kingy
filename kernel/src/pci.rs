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

// 起動時の読み取り専用の一覧。試験のたびに割り込みを止めて PCI バスを探し直さない。
// 1 件 8 バイト（vendor, device, class と revision）。アドレスや BAR は渡さない。
const CAPACITY: usize = 256;
static mut DEVICES: [u8; CAPACITY * 8] = [0; CAPACITY * 8];
static mut COUNT: usize = 0;
static mut FUNCTIONS: [Pci; CAPACITY] = [Pci::new(0, 0, 0); CAPACITY];

pub fn function(index: usize) -> Option<Pci> {
    (index < CAPACITY && index < unsafe { COUNT }).then(|| unsafe { FUNCTIONS[index] })
}

pub fn snapshot() {
    let mut count = 0;
    scan(|device| {
        if count == CAPACITY {
            count += 1;
            return Some(());
        }
        unsafe { FUNCTIONS[count] = device };
        let record = unsafe { &mut DEVICES[count * 8..][..8] };
        record[..4].copy_from_slice(&device.read(0).to_le_bytes());
        record[4..].copy_from_slice(&device.read(8).to_le_bytes());
        count += 1;
        None
    });
    unsafe { COUNT = count };
}

pub fn inventory(buf: &mut [u8]) -> u64 {
    let n = unsafe { COUNT };
    if n > CAPACITY || n * 8 > buf.len() {
        return u64::MAX;
    }
    buf[..n * 8].copy_from_slice(unsafe { &DEVICES[..n * 8] });
    n as u64
}
