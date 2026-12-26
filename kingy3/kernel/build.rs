use std::{env, fs, path::PathBuf};

/// user/ のプログラムを、先にビルドしたディレクトリ（KINGY3_PROGRAMS）から埋め込む
const PROGRAMS: [&str; 8] = ["init", "uart", "files", "app", "attack", "bench", "screen", "runtime"];

fn main() {
    println!("cargo:rustc-link-arg=-Tkernel/kernel.ld");
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rerun-if-env-changed=KINGY3_PROGRAMS");
    let dir = PathBuf::from(env::var_os("KINGY3_PROGRAMS").expect("KINGY3_PROGRAMS がない"));
    let mut table = String::from("#[repr(align(4096))]\nstruct Aligned<T: ?Sized>(T);\nstatic PROGRAMS: &[&[u8]] = &[\n");
    for name in PROGRAMS {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        table += &format!("{{ static FILE: &Aligned<[u8]> = &Aligned(*include_bytes!({:?})); &FILE.0 }},\n", path.display().to_string());
    }
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("programs.rs"), table + "];\n").unwrap();
}
