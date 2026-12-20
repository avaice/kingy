// フォームの部品の操作と、送信する内容の組み立て
use crate::net::{self, Url};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use engine::{Document, NodeId, NodeKind, names};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Check,
    Radio,
    Select,
    Submit,
    Other,
}

// 送るもの。body があれば POST
pub struct Submission {
    pub url: Url,
    pub body: Option<String>,
}

fn input_type(doc: &Document, node: NodeId) -> &str {
    doc.attr(node, names::TYPE).unwrap_or("text")
}

pub fn kind(doc: &Document, node: NodeId) -> Option<Kind> {
    if doc.is_html(node, names::INPUT) {
        let ty = input_type(doc, node);
        let is = |s: &str| ty.eq_ignore_ascii_case(s);
        Some(if is("checkbox") {
            Kind::Check
        } else if is("radio") {
            Kind::Radio
        } else if is("submit") || is("image") {
            Kind::Submit
        } else if is("button") || is("reset") || is("file") || is("hidden") {
            Kind::Other
        } else {
            Kind::Text
        })
    } else if doc.is_html(node, names::TEXTAREA) {
        Some(Kind::Text)
    } else if doc.is_html(node, names::SELECT) {
        Some(Kind::Select)
    } else if doc.is_html(node, names::BUTTON) {
        let ty = input_type(doc, node);
        Some(if ty.eq_ignore_ascii_case("button") || ty.eq_ignore_ascii_case("reset") { Kind::Other } else { Kind::Submit })
    } else {
        None
    }
}

fn form_of(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut at = doc.parent(node);
    while let Some(n) = at {
        if doc.is_html(n, names::FORM) {
            return Some(n);
        }
        at = doc.parent(n);
    }
    None
}

fn text_value(doc: &Document, node: NodeId) -> String {
    if let Some(v) = doc.user_value(node) {
        return v.into();
    }
    if doc.is_html(node, names::TEXTAREA) {
        doc.first_child(node).filter(|&c| doc.kind(c) == NodeKind::Text).map(|c| doc.text(c).into()).unwrap_or_default()
    } else {
        doc.attr(node, names::VALUE).unwrap_or("").into()
    }
}

fn checked(doc: &Document, node: NodeId) -> bool {
    match doc.user_value(node) {
        Some(v) => !v.is_empty(),
        None => doc.attr(node, names::CHECKED).is_some(),
    }
}

fn options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    doc.descendants(select).filter(|&n| doc.is_html(n, names::OPTION) && doc.attr(n, names::DISABLED).is_none()).collect()
}

fn option_label(doc: &Document, option: NodeId) -> &str {
    doc.first_child(option).filter(|&c| doc.kind(c) == NodeKind::Text).map_or("", |c| doc.text(c).trim())
}

// いま選ばれている option（選んでいなければ selected のもの、なければ先頭）
pub fn chosen(doc: &Document, options: &[NodeId], select: NodeId) -> Option<NodeId> {
    let picked = doc.user_value(select).and_then(|v| v.parse::<usize>().ok());
    options
        .iter()
        .copied()
        .find(|n| Some(n.index()) == picked)
        .or_else(|| options.iter().copied().find(|&n| doc.attr(n, names::SELECTED).is_some()))
        .or_else(|| options.first().copied())
}

// 入力欄に打ち込むときの、見出しと、いまの文字
pub fn prompt_info(doc: &Document, node: NodeId) -> (String, String) {
    let label = [names::PLACEHOLDER, names::NAME].iter().find_map(|&a| doc.attr(node, a).filter(|v| !v.is_empty())).unwrap_or("Text");
    let value = text_value(doc, node).chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    (label.into(), value)
}

pub fn set_text(doc: &mut Document, node: NodeId, text: &str) {
    doc.set_user_value(node, text);
}

// チェックを切り替える。ラジオは、同じ名前のほかのものを外す
pub fn toggle(doc: &mut Document, node: NodeId) {
    if kind(doc, node) == Some(Kind::Radio) {
        if checked(doc, node) {
            return;
        }
        if let (Some(form), Some(name)) = (form_of(doc, node), doc.attr(node, names::NAME).map(String::from)) {
            let others: Vec<NodeId> = doc
                .descendants(form)
                .filter(|&n| n != node && kind(doc, n) == Some(Kind::Radio) && doc.attr(n, names::NAME) == Some(name.as_str()))
                .collect();
            for n in others {
                doc.set_user_value(n, "");
            }
        }
        doc.set_user_value(node, "1");
    } else {
        let on = !checked(doc, node);
        doc.set_user_value(node, if on { "1" } else { "" });
    }
}

// 次の選択肢にする
pub fn cycle(doc: &mut Document, node: NodeId) {
    let options = options(doc, node);
    let Some(current) = chosen(doc, &options, node) else {
        return;
    };
    let at = options.iter().position(|&n| n == current).unwrap_or(0);
    let next = options[(at + 1) % options.len()];
    doc.set_user_value(node, &format!("{}", next.index()));
}

// 文字を打つ欄がこれ1つだけのフォームか（Enter で送る）
pub fn lone_text_field(doc: &Document, node: NodeId) -> bool {
    let Some(form) = form_of(doc, node) else {
        return false;
    };
    doc.descendants(form).filter(|&n| kind(doc, n) == Some(Kind::Text) && !doc.is_html(n, names::TEXTAREA)).count() == 1
}

// フォームの値を name=value&... にする。clicked は押されたボタン
fn collect(doc: &Document, form: NodeId, clicked: NodeId) -> String {
    let mut out = String::new();
    let mut add = |name: &str, value: &str| {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&net::encode(name));
        out.push('=');
        out.push_str(&net::encode(value));
    };
    for n in doc.descendants(form) {
        let Some(name) = doc.attr(n, names::NAME).filter(|v| !v.is_empty()) else {
            continue;
        };
        if doc.attr(n, names::DISABLED).is_some() {
            continue;
        }
        if doc.is_html(n, names::INPUT) {
            let ty = input_type(doc, n);
            let is = |s: &str| ty.eq_ignore_ascii_case(s);
            if is("checkbox") || is("radio") {
                if checked(doc, n) {
                    add(name, doc.attr(n, names::VALUE).unwrap_or("on"));
                }
            } else if is("submit") || is("image") {
                if n == clicked {
                    add(name, doc.attr(n, names::VALUE).unwrap_or(""));
                }
            } else if !(is("button") || is("reset") || is("file")) {
                add(name, &text_value(doc, n));
            }
        } else if doc.is_html(n, names::TEXTAREA) {
            add(name, &text_value(doc, n));
        } else if doc.is_html(n, names::SELECT) {
            let options = options(doc, n);
            if let Some(option) = chosen(doc, &options, n) {
                add(name, doc.attr(option, names::VALUE).unwrap_or_else(|| option_label(doc, option)));
            }
        } else if n == clicked && kind(doc, n) == Some(Kind::Submit) {
            add(name, doc.attr(n, names::VALUE).unwrap_or(""));
        }
    }
    out
}

// node（フォームか、その中の部品）のフォームを送る内容にする。base はいまのページ
pub fn submission(doc: &Document, node: NodeId, base: &Url) -> Result<Submission, &'static str> {
    let form = if doc.is_html(node, names::FORM) { Some(node) } else { form_of(doc, node) };
    let form = form.ok_or("no form")?;
    let action = doc.attr(form, names::ACTION).unwrap_or("").trim();
    let target = if action.is_empty() || action.starts_with('#') { base.clone() } else { net::join(base, action).ok_or("bad form action")? };
    let data = collect(doc, form, node);
    if doc.attr(form, names::METHOD).is_some_and(|m| m.eq_ignore_ascii_case("post")) {
        return Ok(Submission { url: target, body: Some(data) });
    }
    let text = target.as_str();
    let end = text.find(['?', '#']).unwrap_or(text.len());
    let url = Url::parse(&format!("{}?{data}", &text[..end]), None).map_err(|_| "bad form action")?;
    Ok(Submission { url, body: None })
}
