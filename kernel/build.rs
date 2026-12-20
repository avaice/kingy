use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=KINGY_UPDATE_PUBLIC_KEY");
    let key = match env::var_os("KINGY_UPDATE_PUBLIC_KEY") {
        Some(path) => {
            let path = PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", path.display());
            let key = fs::read(path).expect("could not read the update public key");
            assert_eq!(key.len(), 32, "expected a raw Ed25519 public key");
            key
        }
        None => vec![0; 32],
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("update-key.bin"), key).unwrap();
}
