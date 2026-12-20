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

    // 起動中に浮動小数点を使わずに済むように、波紋の初期位置と位相を焼く。
    println!("cargo:rerun-if-changed=../assets/kingy.kbmp");
    let logo = fs::read("../assets/kingy.kbmp").unwrap();
    let (w, h) = (logo[1] as usize, logo[2] as usize);
    let mut dots = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let pair = logo[8 + y * w.div_ceil(2) + x / 2];
            let color = if x % 2 == 0 { pair >> 4 } else { pair & 15 };
            if color != 15 {
                dots.push((x, y, color == 12));
            }
        }
    }
    let turn = std::f64::consts::TAU;
    let sine = (0..256)
        .map(|i| ((i as f64 * turn / 256.).sin() * 127.).round() as i8)
        .collect::<Vec<_>>();
    let mut table = format!("const SIN: [i8; 256] = {sine:?};\n");
    table += &format!(
        "const COUNT: usize = {};\nstatic DOTS: [Dot; COUNT] = [\n",
        dots.len()
    );
    for (i, &(x, y, red)) in dots.iter().enumerate() {
        // 黄金角の螺旋で円盤上に均等に分布させる。
        let r = 112. * ((i as f64 + 0.5) / dots.len() as f64).sqrt();
        let angle = (i as f64 * 2.399963 * 256. / turn).round() as u32 % 256;
        let phase = (r * 0.14 * 256. / turn).round() as u32 % 256;
        let (x, y) = (
            3 * x as i32 - 3 * w as i32 / 2 + 1,
            3 * y as i32 - 3 * h as i32 / 2 + 1,
        );
        table += &format!(
            "Dot {{ x: {x}, y: {y}, red: {red}, radius: {}, angle: {angle}, phase: {phase} }},\n",
            r.round()
        );
    }
    fs::write(out.join("ripple.rs"), table + "];").unwrap();
}
