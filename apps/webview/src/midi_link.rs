// WebTraveler で選んだ MIDI は、ページと履歴を残して Player に渡す。
use crate::{api::DialogRequest, download, net::{self, Url}};
use alloc::{boxed::Box, string::String, vec};
use fetch::url::percent_decode;
use web::security::Client;

// from は、リンクのある文書
pub fn confirm(from: Client, url: &web::url::Url) -> Option<DialogRequest> {
    match url.scheme.as_str() {
        "http" | "https" => {}
        "file" if from.is_file() && url.host.as_deref().unwrap_or("").is_empty() => {}
        _ => return None,
    }
    let path = percent_decode(url.pathname().as_bytes());
    let ext = path.rsplit(|&b| b == b'.').next()?;
    if !ext.eq_ignore_ascii_case(b"mid") && !ext.eq_ignore_ascii_case(b"midi") {
        return None;
    }
    if kingy::app_name(&mut [0; 64]) != Some("webtraveler") {
        return None;
    }
    let url = Url::parse(&url.href(), None).ok()?;
    Some(DialogRequest {
        title: "WebTraveler".into(),
        text: kingy::tr("Play this file?", "再生しますか？").into(),
        warning: false,
        buttons: vec!["OK".into(), kingy::tr("Cancel", "キャンセル").into()],
        default: 0, cancel: 1, field: None,
        callback: Box::new(move |frame, button, _| {
            if button == 0 && play(url, from).is_none() {
                frame.dialogs(vec![DialogRequest {
                    title: "WebTraveler".into(),
                    text: kingy::tr("Could not play the MIDI file.", "MIDIファイルを再生できませんでした").into(),
                    warning: true, buttons: vec!["OK".into()], default: 0, cancel: 0, field: None,
                    callback: Box::new(|_, _, _| {}),
                }]);
            }
        }),
    })
}

fn play(url: Url, from: Client) -> Option<()> {
    let path = percent_decode(url.path().as_bytes());
    let path = if url.scheme() == "file" {
        String::from(core::str::from_utf8(path.strip_prefix(b"/")?).ok()?)
    } else {
        let result = net::request(net::page_request("GET", url), download::MAX_SIZE, Some(from)).ok()?;
        if result.truncated || !(200..300).contains(&result.response.status) || !result.body.starts_with(b"MThd") {
            return None;
        }
        download::save(&download::safe_name(&String::from_utf8_lossy(&path)), &result.body)?
    };
    kingy::launch("player", &path).ok()
}
