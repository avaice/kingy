fn main() {
    println!("cargo:rustc-link-arg=-Tuser/user.ld");
    println!("cargo:rerun-if-changed=user.ld");
}
