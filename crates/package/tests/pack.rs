use package::{HEADER_SIZE, Package, icon_at, pack};

fn file(path: &str, text: &str) -> (String, Vec<u8>) {
    (path.to_string(), text.as_bytes().to_vec())
}

// 中身は IHDR まで（pack は大きさしか見ない）
fn png(size: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    b.extend_from_slice(&size.to_be_bytes());
    b.extend_from_slice(&size.to_be_bytes());
    b
}

const MANIFEST: &str = r#"{
  "name": { "en": "Todo", "ja": "やること" },
  "permissions": ["Read", "External"],
  "resizable": false,
  "file_types": ["XLSX", "csv", "xlsx"],
  "min_width": 320,
  "max_height": 600,
  "icon": "icon.png",
  "small_icon": "small.png",
  "connectors": {
    "add": {
      "permissions": ["Write", "Settings"],
      "description": "Add a task.",
      "parameters": { "type": "object", "properties": { "text": { "type": "string" } } },
      "label": { "en": "Add {text}|Added {text}|Could not add {text}", "ja": "{text} を追加します|{text} を追加しました|{text} を追加できませんでした" }
    },
    "count": {}
  }
}"#;

fn files() -> Vec<(String, Vec<u8>)> {
    vec![
        file("app.json", MANIFEST),
        file("index.html", "<script type=module src=main.ts></script>"),
        file("main.ts", "import { add } from './lib.ts';\nconst n: number = add(1, 2);"),
        file("lib.ts", "export function add(a: number, b: number): number { return a + b; }"),
        file("connectors.ts", "kingy.connector('add', (r: string) => r);"),
        file("strings/ja.json", "{}"),
        ("icon.png".to_string(), png(32)),
        ("small.png".to_string(), png(16)),
    ]
}

#[test]
fn round_trip() {
    let bytes = pack(&files()).unwrap();
    assert_eq!(&bytes[..4], b"KNGY");
    assert_eq!(bytes[5], 2);
    assert_eq!(bytes[6], 2);
    let p = Package::open(&bytes).unwrap();
    assert_eq!(p.name(0), "Todo");
    assert_eq!(p.name(1), "やること");
    assert_eq!(p.connectors().collect::<Vec<_>>(), ["add", "count"]);
    assert_eq!(p.file_types().collect::<Vec<_>>(), ["xlsx", "csv"]);
    assert_eq!(p.file("lib.ts").unwrap(), b"export function add(a: number, b: number): number { return a + b; }");
    assert_eq!(p.file("strings/ja.json").unwrap(), b"{}");
    assert!(p.file("nope").is_none());
    // コネクタの表: 権限、説明、空白を除いた引数
    let add = &bytes[HEADER_SIZE..];
    assert_eq!(add[24], 0x22);
    assert!(add[32..160].starts_with(b"Add a task.\0"));
    assert!(add[160..416].starts_with(br#"{"type":"object","properties":{"text":{"type":"string"}}}"#));
    assert_eq!(bytes[16], 5);
    assert_eq!(bytes[17], 1);
    assert_eq!(&bytes[104..112], &[64, 1, 0, 0, 0, 0, 88, 2]);
    for (size, path) in [(16, "small.png"), (32, "icon.png")] {
        let (at, len) = icon_at(&bytes, size).unwrap();
        assert_eq!(&bytes[at..at + len], p.file(path).unwrap());
    }
}

#[test]
fn errors() {
    let mut f = files();
    f.push(file("bad.ts", "let a: number = ;\n"));
    f.push(file("bad2.js", "\nfunction (\n"));
    let e = pack(&f).unwrap_err();
    assert!(e.contains("bad.ts:1:17: SyntaxError"), "{e}");
    assert!(e.contains("bad2.js:2:"), "{e}");

    let mut f = files();
    f.retain(|(p, _)| p != "connectors.ts");
    assert!(pack(&f).unwrap_err().contains("connectors.ts is missing"));

    let mut f = files();
    f[0] = file("app.json", r#"{ "name": { "en": "x" }, "connectors": { "a": { "permissions": ["Root"] } } }"#);
    assert!(pack(&f).unwrap_err().contains("unknown permission 'root'"));

    let mut f = files();
    f[0] = file("app.json", r#"{ "name": { "en": "x" }, "min_width": 500, "max_width": 400 }"#);
    assert!(pack(&f).unwrap_err().contains("min_width is larger than max_width"));

    let mut f = files();
    f[0] = file("app.json", r#"{ "name": { "en": "x" }, "min_height": 0 }"#);
    assert!(pack(&f).unwrap_err().contains("min_height must be"));

    let mut f = files();
    f[0] = file("app.json", "{ \"name\": ");
    assert!(pack(&f).unwrap_err().starts_with("app.json:1:"));
}

// 権限を決める引数の種類は、コネクタの表に入り、名前で引ける
#[test]
fn arguments() {
    const TOOL: &str = r#""description": "x", "parameters": { "type": "object" }"#;
    let mut f = files();
    let manifest = format!(
        r#"{{ "name": {{ "en": "x" }}, "connectors": {{ "add": {{ {TOOL}, "permission_argument": "permissions" }}, "run": {{ {TOOL}, "app_argument": "path" }}, "count": {{}} }} }}"#
    );
    f[0] = file("app.json", &manifest);
    let bytes = pack(&f).unwrap();
    let p = Package::open(&bytes).unwrap();
    assert_eq!(p.argument("add"), Some(package::ARGUMENT_PERMISSIONS));
    assert_eq!(p.argument("run"), Some(package::ARGUMENT_APP));
    assert_eq!(p.argument("count"), Some(package::ARGUMENT_NONE));
    assert_eq!(p.argument("nope"), None);

    let errors = [
        (format!(r#"{{ {TOOL}, "permission_argument": "path" }}"#), "permission_argument must be \"permissions\""),
        (format!(r#"{{ {TOOL}, "permission_argument": "permissions", "app_argument": "path" }}"#), "cannot be used together"),
        (String::from(r#"{ "permission_argument": "permissions" }"#), "permission_argument is for an AI tool"),
    ];
    for (connector, error) in errors {
        let mut f = files();
        f[0] = file("app.json", &format!(r#"{{ "name": {{ "en": "x" }}, "connectors": {{ "a": {connector} }} }}"#));
        assert!(pack(&f).unwrap_err().contains(error), "{connector}");
    }
}

#[test]
fn bad_file_types() {
    let error = |types: &str| {
        let mut files = files();
        files[0] = file("app.json", &format!(r#"{{ "name": {{ "en": "A" }}, "file_types": {types} }}"#));
        pack(&files).unwrap_err()
    };
    assert!(error(r#""csv""#).contains("must be an array"));
    assert!(error(r#"[".csv"]"#).contains("without the dot"));
    assert!(error(r#"["abcdefghijklmnopq"]"#).contains("without the dot"));
    let many: Vec<String> = (0..200).map(|i| format!("\"t{i}\"")).collect();
    assert!(error(&format!("[{}]", many.join(","))).contains("too long"));
}
