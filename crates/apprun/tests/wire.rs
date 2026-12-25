//! ページのタスクからの知らせを、親が受け取るところ
use fetch::Url;
use webview::page::{State, shown_url};
use webview::wire::{Fields, Joiner, LIMIT, Reader, parts};

// 分けて送った知らせのうち、そろったもの
fn join(joiner: &mut Joiner, kind: u8, body: &[u8]) -> Vec<(u8, Vec<u8>)> {
    parts(kind, body).filter_map(|part| joiner.push(&part)).collect()
}

#[test]
fn long_messages() {
    let mut joiner = Joiner::default();
    for len in [0, 1, 8 << 10, (8 << 10) + 1, 100_000, LIMIT] {
        let body: Vec<u8> = (0..len).map(|i| i as u8).collect();
        assert!(join(&mut joiner, b'S', &body) == [(b'S', body)], "{len}");
    }
    // 上限を超えたら最後まで捨てて、次の知らせから受け取る
    for over in [LIMIT + 1, LIMIT * 2 + 1] {
        assert!(join(&mut joiner, b'S', &vec![0; over]).is_empty());
        assert_eq!(join(&mut joiner, b'H', b"next"), [(b'H', b"next".to_vec())]);
    }
    assert!(joiner.push(b"").is_none());
}

#[test]
fn broken_values() {
    let mut fields = Fields::default();
    fields.text("a\0b").number(7);
    let mut reader = Reader(&fields.0);
    assert_eq!((reader.text().as_deref(), reader.number(), reader.number()), (Some("a\0b"), Some(7), None));
    for short in 0..fields.0.len() {
        let mut reader = Reader(&fields.0[..short]);
        assert!(reader.text().is_none() || reader.number().is_none(), "{short}");
    }
    assert!(Reader(&u32::MAX.to_le_bytes()).bytes().is_none());
    assert!(Reader(&[1, 0, 0, 0, 0xFF]).text().is_none());
}

#[test]
fn state() {
    let state = State { url: "https://a.test/".into(), title: "x\0y".into(), secure: "secure".into(), progress: 60, back: true, ..State::default() };
    let mut bytes = state.encode();
    assert!(State::decode(&bytes) == Some(state));
    assert!(State::decode(&bytes[..bytes.len() - 1]).is_none());
    bytes.push(0);
    assert!(State::decode(&bytes).is_none());
}

// 長い URL を切っても、本当のホストが見える
#[test]
fn long_urls() {
    let long = "bank.test".repeat(100);
    for user in [long.clone(), format!(":{long}"), format!("bank.test:{long}")] {
        let url = Url::parse(&format!("https://{user}@evil.test/{long}"), None).unwrap();
        let shown = shown_url(&url, 100);
        assert!(shown.starts_with("https://evil.test/bank.test") && shown.len() == 100, "{shown}");
    }
    let url = |text| Url::parse(text, None).unwrap();
    assert_eq!(shown_url(&url("https://evil.test/abc"), 20), "https://evil.test/ab");
    assert_eq!(shown_url(&url("https://a@evil.test/"), 100), "https://a@evil.test/");
}
