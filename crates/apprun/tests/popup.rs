//! 新しいウィンドウへ渡す、行き先と頼んだページのこと
use web::security::Client;
use webview::guard::{Initiator, Visiting};
use webview::net::Url;

fn asked(to: &str, from: &str, policy: &str) -> Visiting {
    let client = Client { url: from.into(), origin: "https://a.test".into(), ..Client::default() };
    Visiting { url: Url::parse(to, None).unwrap(), body: None, form: false, from: Some(Initiator::new(client, policy)) }
}

// 開いた側が送る Referer
fn referrer(to: &Visiting) -> Option<String> {
    to.from.as_ref().unwrap().referrer(&to.url)
}

#[test]
fn referrer_policy() {
    for (policy, sent) in [
        ("", Some("https://a.test/")),
        ("no-referrer", None),
        ("same-origin", None),
        ("unsafe-url", Some("https://a.test/page?q=1")),
        ("x\nhttps://bank.test/", Some("https://a.test/")), // 改行で、次の行を書き換えられない
        ("no-referrer\r\nhttps://bank.test/\nhttps://bank.test/", Some("https://a.test/")),
    ] {
        let text = asked("https://b.test/", "https://a.test/page?q=1", policy).encode(1024).unwrap();
        assert_eq!(text.split('\n').count(), 4, "{policy:?}");
        let to = Visiting::decode(&text).unwrap();
        assert_eq!(referrer(&to).as_deref(), sent, "{policy:?}");
        assert_eq!(to.from.unwrap().client.origin, "https://a.test", "{policy:?}");
    }
}

#[test]
fn limits() {
    // 長い Referer は、オリジンだけにする
    let text = asked("https://a.test/", &format!("https://a.test/{}", "x".repeat(2000)), "").encode(1024).unwrap();
    assert_eq!(referrer(&Visiting::decode(&text).unwrap()).as_deref(), Some("https://a.test/"));
    assert!(asked(&format!("https://b.test/{}", "x".repeat(2000)), "https://a.test/", "").encode(1024).is_none());
    // URL の改行は、読むときに消える
    assert_eq!(asked("https://b.test/\nhttps://c.test/", "https://a.test/", "").encode(1024).unwrap().split('\n').count(), 4);
    for text in ["", "https://b.test/", "file:///a.txt\nhttps://a.test\n\n", "javascript:1\nhttps://a.test\n\n", "\nhttps://a.test\n\n"] {
        assert!(Visiting::decode(text).is_none(), "{text:?}");
    }
}
