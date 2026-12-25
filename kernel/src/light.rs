// 画面とキーボードバックライトの明るさ。それぞれのドライバが届け出た関数で変える
use driver::Light;

type Change = extern "C" fn(light: Light, change: isize);

static mut CHANGES: [Option<Change>; Light::COUNT] = [None; Light::COUNT];

pub fn register(light: Light, change: Change) {
    unsafe { CHANGES[light as usize] = Some(change) };
}

// 明るさのキーが押された。change は変える段数
pub fn press(light: Light, change: isize) {
    if let Some(f) = unsafe { CHANGES[light as usize] } {
        f(light, change);
    }
}
