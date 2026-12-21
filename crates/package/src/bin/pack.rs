//! Mac で HTML アプリのフォルダを 1 つのパッケージにする: pack <フォルダ> <出力>
use std::path::Path;

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.push((rel, std::fs::read(&path)?));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, dir, out] = &args[..] else {
        eprintln!("usage: pack <folder> <output>");
        std::process::exit(2);
    };
    let mut files = Vec::new();
    if let Err(e) = collect(Path::new(dir), Path::new(dir), &mut files) {
        eprintln!("{dir}: {e}");
        std::process::exit(1);
    }
    // test.json と test/（./dev.sh check と apprun --test が使う）は、パッケージに入れない
    files.retain(|(path, _)| path != "test.json" && !path.starts_with("test/"));
    match package::pack(&files) {
        Ok(bytes) => std::fs::write(out, bytes).unwrap_or_else(|e| {
            eprintln!("{out}: {e}");
            std::process::exit(1);
        }),
        Err(e) => {
            eprintln!("{dir}:\n{e}");
            std::process::exit(1);
        }
    }
}
