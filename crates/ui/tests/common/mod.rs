use font::Fonts;
use ui::Look;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/fonts");

/// 焼いたフォント（./dev.sh build が作る）で字を用意する。なければ None
pub fn look(fonts: &mut Fonts, scale: i32) -> Option<Look> {
    loop {
        match Look::new(fonts, scale) {
            Ok(look) => return Some(look),
            Err(missing) => fonts.add(std::fs::read(format!("{DIR}/{}", missing.file())).ok()?).ok()?,
        }
    }
}
