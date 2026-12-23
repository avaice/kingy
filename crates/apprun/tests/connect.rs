//! kingy.connect: アプリから手元のサーバーに直接つなぐ
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const JS: &str = r#"
const bytes = text => new TextEncoder().encode(text);
const text = bytes => new TextDecoder().decode(bytes);
async function all(connection) {
  let got = "";
  for (let part = await connection.read(); part !== null; part = await connection.read()) got += text(part);
  return got;
}
const fail = promise => promise.then(() => "connected", error => error);
async function main() {
  // iframe のページがあっても、結果はつないだページに届く
  document.body.append(Object.assign(document.createElement("iframe"), { srcdoc: "<p>x</p><script>setInterval(() => {}, 1)</script>" }));
  const results = [];
  const plain = await kingy.connect("127.0.0.1", PLAIN);
  const big = new Uint8Array(3000000).map((_, i) => i % 251);
  await plain.write(big);
  plain.write(bytes("end"));
  results.push(await all(plain));
  results.push((await fail(kingy.connect("127.0.0.1", CLOSED))).message);

  const refused = await fail(kingy.connect("localhost", SECURE, { tls: true }));
  results.push(refused.message, refused.certificate === "HASH");
  results.push((await fail(kingy.connect("localhost", SECURE, { tls: true, certificate: "00".repeat(32) }))).message);
  const secure = await kingy.connect("localhost", SECURE);
  await secure.startTls({ host: "localhost", certificate: refused.certificate });
  await secure.write(bytes("abc\n"));
  results.push(text(await secure.read()).trim());
  // カーネルの送信バッファ（128 KB）より大きいものを送り切ってから、返事を待つ
  await secure.write(new Uint8Array(400000).fill(97));
  await secure.write(bytes("b\n"));
  let end = await secure.read();
  while (!end.includes(98)) end = await secure.read();
  results.push("all");
  secure.close();
  results.push(await secure.write(bytes("x")).then(() => "sent", () => "closed"));
  document.getElementById("results").textContent = results.join(" ");
}
main().catch(error => document.getElementById("results").textContent = String(error));
"#;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn openssl(folder: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("openssl").args(args).current_dir(folder).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

// 自分で署名した証明書で待ち、届いた行を逆順にして返す
fn secure_server(folder: &Path) -> (Server, u16, String) {
    openssl(folder, &["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "key.pem", "-out", "cert.pem", "-subj", "/CN=localhost"]);
    let print = String::from_utf8(openssl(folder, &["x509", "-in", "cert.pem", "-noout", "-fingerprint", "-sha256"])).unwrap();
    let hash = print.trim().rsplit_once('=').unwrap().1.replace(':', "").to_lowercase();
    let port = free_port();
    let server = Command::new("openssl")
        .args(["s_server", "-rev", "-quiet", "-cert", "cert.pem", "-key", "key.pem", "-accept", &format!("127.0.0.1:{port}")])
        .current_dir(folder)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let server = Server(server);
    let start = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < Duration::from_secs(10), "s_server が待ち始めません");
        std::thread::sleep(Duration::from_millis(20));
    }
    (server, port, hash)
}

#[test]
fn an_app_talks_to_servers() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("connect");
    let _ = std::fs::remove_dir_all(&folder);
    let app = folder.join("connect");
    std::fs::create_dir_all(&app).unwrap();

    // 全部受け取ってから、中身が正しいかを返して閉じる
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let plain = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut data = vec![0; 3_000_003];
        stream.read_exact(&mut data).unwrap();
        let good = data[..3_000_000].iter().enumerate().all(|(i, &byte)| byte == (i % 251) as u8) && data.ends_with(b"end");
        stream.write_all(if good { b"good" } else { b"bad" }).unwrap();
    });
    let (_server, secure, hash) = secure_server(&folder);

    let js = JS.replace("PLAIN", &plain.to_string()).replace("CLOSED", &free_port().to_string()).replace("SECURE", &secure.to_string()).replace("HASH", &hash);
    std::fs::write(app.join("main.js"), js).unwrap();
    std::fs::write(app.join("index.html"), "<title>connect</title><p id=results></p><script src=main.js></script>").unwrap();
    std::fs::write(app.join("app.json"), r#"{"name": {"en": "connect"}, "permissions": ["External"]}"#).unwrap();
    std::fs::write(
        app.join("test.json"),
        r##"{"steps": ["wait 15000"], "expect": [{"text": "#results", "is": "good connection certificate true certificate cba all closed"}]}"##,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_apprun"))
        .arg(&app)
        .args(["--test", "--out"])
        .arg(folder.join("out"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}
