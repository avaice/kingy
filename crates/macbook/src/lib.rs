#![no_std]

pub mod keyboard;
pub mod light;
pub mod lpss;
pub mod smc;
pub mod topcase;
pub mod trackpad;
#[cfg(test)]
#[path = "../../driver/src/usage.rs"] // driver は x86 でしかビルドできず、テストが動かなくなるので、番号だけを使う
mod usage;

const APPLE: u16 = 0x05AC;
const PRODUCTS: core::ops::RangeInclusive<u16> = 0x0259..=0x025B; // 英語・ISO・日本語配列

// MacBook Pro 13" Retina の、内蔵のキーボードとトラックパッド（1つの USB の機器）か
pub fn is_internal(vendor: u16, product: u16) -> bool {
    vendor == APPLE && PRODUCTS.contains(&product)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_internal_device() {
        for product in [0x0259, 0x025A, 0x025B] {
            assert!(is_internal(APPLE, product));
        }
        assert!(!is_internal(APPLE, 0x024F)); // 外付けの Apple のキーボード
        assert!(!is_internal(APPLE, 0x820B));
        assert!(!is_internal(0x046D, 0x025B));
    }
}
