// JS エンジンが使うメモリ
use i3engine_js::{CodeMemory, Vm};

pub fn prepare(vm: &mut Vm) {
    // 空いた JS ヒープのページを OS に返す
    vm.set_discard(|p, n| {
        kingy::discard(p as usize, n);
    });
    // よく動く関数の機械語。いっぱいになったら、残りの関数は機械語にしない
    vm.set_code_memory(CodeMemory {
        size: ((kingy::memory().1 as usize) / 64).next_multiple_of(1 << 20).clamp(2 << 20, 16 << 20),
        reserve: kingy::reserve,
        release: kingy::release,
        discard: kingy::discard,
        executable: kingy::executable,
    });
}
