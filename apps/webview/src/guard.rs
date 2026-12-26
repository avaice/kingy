// 通信の見張り。どの文書が頼んだかを持ち、送る前とリダイレクトのたびに行き先を確かめて、応答を見せてよいかを決める
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;
use engine::Document;
use fetch::Url;
use fetch::http::{Request, Response};
use web::net::{Credentials, NetRequest, Redirect, Tainting};
use web::security::{self, Client, Context, Kind, Policies, ScriptMeta, Space, Storage};

use crate::cookie::Scope;
use crate::wire::{Fields, Reader};
use crate::{hsts, session, sites};

pub const FAILED: &str = "net::ERR_FAILED";

// 2 つの文書のうち、より外側のネットワークから来たもの
pub fn outer(one: Client, other: &Client) -> Client {
    if other.space > one.space { other.clone() } else { one }
}

// space にある url の文書
fn document(space: Space, url: &str) -> Client {
    Context { space, ..Context::default() }.client(url)
}

// url の応答に移されたあとで、つなぐ相手を制限する文書
pub fn moved(limit: Option<Client>, url: &Url, space: Space) -> Client {
    let server = document(space, url.as_str());
    match limit {
        Some(limit) => outer(limit, &server),
        None => server,
    }
}

// 通信を頼んだ文書
#[derive(Clone, Default)]
pub struct Initiator {
    pub client: Client,
    policy: String, // Referrer Policy
}

impl Initiator {
    pub fn new(client: Client, policy: &str) -> Initiator {
        // ページの書いた文字なので、別のタスクへ渡すときの区切り（改行）が入ったものは、知らない値と同じに扱う
        let policy = Some(policy.trim()).filter(|policy| !policy.contains(char::is_control)).unwrap_or("");
        Initiator { client, policy: policy.to_ascii_lowercase() }
    }

    pub fn of(doc: &Document, url: &Url, context: &Context) -> Initiator {
        Initiator::new(context.client(url.as_str()), web::net::referrer_policy(doc).unwrap_or(""))
    }

    // Referer を送らないことにする
    pub fn without_referrer(self) -> Initiator {
        Initiator { policy: "no-referrer".into(), ..self }
    }

    // この文書から url へ移ってよいか（file: は file: の文書からだけ）
    pub fn may_open(&self, url: &Url) -> bool {
        url.scheme() != "file" || self.client.is_file()
    }

    // to へ送る Referer（Referrer Policy）
    pub fn referrer(&self, to: &Url) -> Option<String> {
        let url = Url::parse(&self.client.url, None).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
        let same = url.same_origin(to);
        let down = url.scheme() == "https" && to.scheme() != "https";
        let (full, origin) = match self.policy.as_str() {
            "no-referrer" | "never" => (false, false),
            "same-origin" => (same, false),
            "origin" => (false, true),
            "strict-origin" => (false, !down),
            "origin-when-cross-origin" | "origin-when-crossorigin" => (same, true),
            "no-referrer-when-downgrade" | "default" => (!down, false),
            "unsafe-url" | "always" => (true, true),
            _ => (same, !down),
        };
        if full {
            return Some(String::from(url.as_str().split('#').next().unwrap_or("")));
        }
        origin.then(|| format!("{}/", origin_of(&url)))
    }

    // CORS でない通信の Origin に、出どころを入れてよいか
    fn shows_origin(&self, to: &Url) -> bool {
        match self.policy.as_str() {
            "no-referrer" | "never" => false,
            "same-origin" => relation(&self.client, to) == Relation::SameOrigin,
            "origin" | "origin-when-cross-origin" | "origin-when-crossorigin" | "unsafe-url" | "always" => true,
            _ => !self.client.origin.starts_with("https:") || to.scheme() == "https",
        }
    }
}

// "https://example.com:8443" の形
pub fn origin_of(url: &Url) -> String {
    let port = url.port().map_or(String::new(), |port| format!(":{port}"));
    format!("{}://{}{port}", url.scheme(), url.host().unwrap_or(""))
}

// 要求元と行き先の近さ
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
enum Relation {
    SameOrigin,
    SameSite,
    CrossSite,
}

fn relation(client: &Client, to: &Url) -> Relation {
    match Url::parse(&client.origin, None) {
        Ok(from) if from.same_origin(to) => Relation::SameOrigin,
        Ok(from) if same_site(&from, to) => Relation::SameSite,
        _ => Relation::CrossSite,
    }
}

pub fn same_site(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && site(a.host().unwrap_or("")) == site(b.host().unwrap_or(""))
}

// 通信の途中で書き換えられないとみなせる相手か（Secure Contexts）
pub fn trustworthy(url: &Url) -> bool {
    web_url(url).is_some_and(|url| security::trustworthy(&url))
}

fn web_url(url: &Url) -> Option<web::url::Url> {
    web::url::Url::parse(url.as_str(), None)
}

pub fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

// Public Suffix List。最初の空行より後に、1 行に 1 つずつバイト順に並ぶ（tools/bake_suffixes.py が作る）
const SUFFIXES: &str = include_str!("suffixes.txt");

fn listed(rule: &str) -> bool {
    let rules = SUFFIXES.split_once("\n\n").map_or("", |(_, rules)| rules);
    let (mut low, mut high) = (0, rules.len());
    while low < high {
        let mid = (low + high) / 2;
        let start = rules[..mid].rfind('\n').map_or(0, |at| at + 1);
        let end = rules[mid..].find('\n').map_or(rules.len(), |at| mid + at);
        match rules[start..end].cmp(rule) {
            Ordering::Equal => return true,
            Ordering::Less => low = end + 1,
            Ordering::Greater => high = start,
        }
    }
    false
}

// host のうち、誰でも下に名前を取れる部分（public suffix）
fn suffix(host: &str) -> &str {
    let name = host.strip_suffix('.').unwrap_or(host);
    let mut at = 0;
    loop {
        let rest = &name[at..];
        let Some(dot) = rest.find('.') else { return &host[at..] };
        if listed(&format!("!{rest}")) {
            return &host[at + dot + 1..];
        }
        if listed(rest) || listed(&format!("*{}", &rest[dot..])) {
            return &host[at..];
        }
        at += dot + 1;
    }
}

// 誰でも下に名前を取れるドメインか
pub fn public_suffix(domain: &str) -> bool {
    !is_ip(domain) && suffix(domain) == domain
}

// 登録できるドメイン。なければ host のまま
pub fn site(host: &str) -> &str {
    if is_ip(host) {
        return host;
    }
    let above = &host[..host.len() - suffix(host).len()];
    above.strip_suffix('.').map_or(host, |above| &host[above.rfind('.').map_or(0, |at| at + 1)..])
}

// 応答のヘッダーにある CSP
pub fn policies(headers: &[(String, String)], url: &Url) -> Policies {
    let mut policies = Policies::default();
    for (_, value) in headers.iter().filter(|(name, _)| name == "content-security-policy") {
        policies.add(value, url.as_str(), false);
    }
    policies
}

// 転送された移動の続き。別の子のタスクが途中まで進めた
#[derive(Clone)]
pub struct Onward {
    pub last: Url,  // 転送したサーバーの URL
    pub count: u32, // 転送された数
    relation: Relation,
    forgotten: bool,
}

impl Onward {
    pub fn new(last: Url, count: u32, guard: Option<&Guard>) -> Onward {
        let (relation, forgotten) = guard.map_or((Relation::SameOrigin, false), |guard| (guard.relation, guard.forgotten));
        Onward { last, count, relation, forgotten }
    }
}

// ページの移動の頼み。from はページが頼んだときの文書で、利用者が開いたときは None
#[derive(Clone)]
pub struct Visiting {
    pub url: Url,
    pub body: Option<String>, // POST の中身
    pub form: bool,
    pub from: Option<Initiator>,
    pub limit: Option<Client>, // 前にページが移した所へ戻るときと、転送された続きで、つなぐ相手を制限する文書
    pub onward: Option<Onward>,
}

impl Visiting {
    // ページの頼みを受けてよいか
    pub fn allowed(&self) -> bool {
        self.from.as_ref().is_none_or(|from| {
            from.may_open(&self.url) && (!self.form || web_url(&self.url).is_some_and(|url| from.client.csp.allows_form(&url, false)))
        })
    }

    // つなぐ相手を制限する文書
    pub fn limit(&self) -> Option<Client> {
        let from = self.from.as_ref().filter(|_| self.onward.is_none());
        from.map(|from| from.client.clone()).or_else(|| self.limit.clone())
    }

    pub fn user(url: Url) -> Visiting {
        Visiting::again(url, None)
    }

    // 履歴の url をもう一度開く
    pub fn again(url: Url, limit: Option<Client>) -> Visiting {
        Visiting { url, body: None, form: false, from: None, limit, onward: None }
    }

    pub fn asked(from: Initiator, url: Url) -> Visiting {
        Visiting { from: Some(from), ..Visiting::user(url) }
    }

    pub fn form(from: Initiator, url: Url, body: Option<String>) -> Visiting {
        Visiting { body, form: true, ..Visiting::asked(from, url) }
    }

    // 新しいウィンドウの引数にする: URL、頼んだ文書の場所と出どころ（encode_limit）、Referrer Policy、Referer を 1 行ずつ。max byte に収まらなければ None
    pub fn encode(&self, max: usize) -> Option<String> {
        let from = self.from.as_ref()?;
        let referrer = from.referrer(&self.url).unwrap_or_default();
        let short = Url::parse(&referrer, None).map_or(String::new(), |url| format!("{}/", origin_of(&url)));
        let text = |referrer: &str| format!("{}\n{}\n{}\n{referrer}", self.url.as_str(), encode_limit(Some(&from.client)), from.policy);
        [text(&referrer), text(&short)].into_iter().find(|text| text.len() <= max)
    }

    // 別の子のタスクへ渡す（files::confine）
    pub fn pack(&self, out: &mut Fields) {
        out.text(self.url.as_str()).number(self.form.into()).number(self.body.is_some().into()).text(self.body.as_deref().unwrap_or(""));
        out.number(self.from.is_some().into());
        if let Some(from) = &self.from {
            out.text(&from.client.url).text(&encode_limit(Some(&from.client))).text(&from.policy);
            let forms = if self.form { from.client.csp.form_actions() } else { Vec::new() };
            out.number(forms.len() as u64);
            for (policy, own) in &forms {
                out.text(policy).text(own);
            }
        }
        out.text(&encode_limit(self.limit.as_ref())).number(self.onward.is_some().into());
        if let Some(Onward { last, count, relation, forgotten }) = &self.onward {
            out.text(last.as_str()).number((*count).into()).number(*relation as u64).number((*forgotten).into());
        }
    }

    pub fn unpack(from: &mut Reader) -> Option<Visiting> {
        let url = Url::parse(&from.text()?, None).ok()?;
        let form = from.number()? != 0;
        let body = (from.number()? != 0, from.text()?);
        let asked = from.number()? != 0;
        let initiator = if asked {
            let referrer = from.text()?;
            let (client, policy) = (decode_limit(&from.text()?)?, from.text()?);
            let mut csp = Policies::default();
            for _ in 0..from.number()? {
                csp.add(&from.text()?, &from.text()?, false);
            }
            Some(Initiator { client: Client { url: referrer, csp: Arc::new(csp), ..client }, policy })
        } else {
            None
        };
        let limit = decode_limit(&from.text()?);
        let onward = if from.number()? != 0 {
            let (last, count) = (Url::parse(&from.text()?, None).ok()?, from.number()? as u32);
            let relation = match from.number()? {
                0 => Relation::SameOrigin,
                1 => Relation::SameSite,
                _ => Relation::CrossSite,
            };
            Some(Onward { last, count, relation, forgotten: from.number()? != 0 })
        } else {
            None
        };
        Some(Visiting { url, form, body: body.0.then_some(body.1), from: initiator, limit, onward })
    }

    // 子のタスクが引き継ぐ移動を、親が確かめて直す。owner はその子のサイト、asker は初めに頼んだ子のサイト。
    // first は、転送された続きのとき、初めに引き継いだ移動。続けてよければ true
    pub fn vet(&mut self, owner: Option<&str>, asker: Option<&str>, first: Option<&Visiting>) -> bool {
        let site = |url: &str| session::site(url);
        if self.onward.as_ref().is_some_and(|onward| site(onward.last.as_str()).as_deref() != owner) {
            return false;
        }
        if let Some(first) = first {
            let count = |visiting: &Visiting| visiting.onward.as_ref().map_or(0, |onward| onward.count);
            if count(self) <= count(first) || self.body.is_some() && first.body.is_none() {
                return false;
            }
            (self.from, self.form) = (first.from.clone(), first.form);
        }
        let Some(from) = &mut self.from else { return self.body.is_none() };
        // ほかのサイトの iframe も頼めるが、行き先と同じサイトからだとは、その子に言わせない
        let named = site(&from.client.origin);
        if named.is_some() && named.as_deref() != asker && named == site(self.url.as_str()) {
            (from.client.origin, from.client.url) = ("null".into(), String::new());
        }
        true
    }

    pub fn decode(text: &str) -> Option<Visiting> {
        let mut lines = text.split('\n');
        let (url, client, policy, referrer) = (lines.next()?, lines.next()?, lines.next()?, lines.next()?);
        let url = Url::parse(url, None).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
        let client = Client { url: referrer.into(), ..decode_limit(client)? };
        Some(Visiting::asked(Initiator::new(client, policy), url))
    }
}

// 取りに行くスタイルシートと、<link> に書いてある条件
#[derive(Clone)]
pub struct Sheet {
    pub url: Url,
    pub integrity: String,
    pub nonce: String,
    pub cors: Option<Credentials>, // crossorigin 属性があるとき
}

impl Sheet {
    pub fn plain(url: Url) -> Sheet {
        Sheet { url, integrity: String::new(), nonce: String::new(), cors: None }
    }

    // <link> に書いてあるもの
    pub fn link(url: Url, nonce: String, cors: Option<&str>, integrity: Option<&str>) -> Sheet {
        let cors = cors.map(|v| if v.eq_ignore_ascii_case("use-credentials") { Credentials::Include } else { Credentials::SameOrigin });
        Sheet { url, integrity: String::from(integrity.unwrap_or("")), nonce, cors }
    }

    // 同じ結果になるものを見分ける名前
    pub fn key(&self) -> String {
        let url = self.url.as_str().split('#').next().unwrap_or("");
        if self.cors.is_none() && self.integrity.is_empty() { String::from(url) } else { format!("{url} {:?} {}", self.cors, self.integrity) }
    }
}

// 制限する文書を、別のタスクへ渡す形（なければ空）
pub fn encode_limit(limit: Option<&Client>) -> String {
    limit.map_or(String::new(), |client| format!("{} {}", client.space as u8, client.origin))
}

pub fn decode_limit(text: &str) -> Option<Client> {
    let (space, url) = text.split_once(' ')?;
    let space = [Space::Loopback, Space::Local].into_iter().find(|&known| space == format!("{}", known as u8)).unwrap_or_default();
    Some(document(space, url))
}

// 一番外に出す文書の通信で扱う cookie（利用者がサイトに断っていれば None）
pub fn own_cookies(url: &Url) -> Option<Scope> {
    (sites::of(url.as_str()).storage != Storage::Blocked).then_some(Scope::ALL)
}

// client の文書からの通信で、url の cookie を扱ってよいか（利用者が、その文書を開いているサイトに決めた範囲）
pub fn may_store(client: &Client, url: &Url) -> bool {
    match client.storage {
        Storage::Allowed => true,
        Storage::FirstParty => !far(client, url),
        Storage::Blocked => false,
    }
}

// 別のサイトの中の文書か、別のサイトへの通信か
fn far(client: &Client, url: &Url) -> bool {
    client.third_party || relation(client, url) == Relation::CrossSite
}

pub struct Guard {
    from: Initiator,
    limit: Option<Client>,    // 転送された続きで、つなぐ相手を制限する文書
    embedder: Option<Client>, // iframe の中に出すとき、その iframe のある文書
    kind: Kind,
    dest: &'static str,
    mode: &'static str,
    script: Option<ScriptMeta>,
    form: bool,
    credentials: Credentials,
    pub redirect: Redirect,
    named: Vec<(String, String)>, // ページが付けたヘッダー
    pub tainting: Tainting,
    at: Option<Url>,     // 前に確かめた行き先
    forgotten: bool,     // 別の出どころを経由して、要求元の出どころを名乗れない
    relation: Relation,  // リダイレクトも含めて、一番遠いもの
    engine: bool,        // fetch() と XMLHttpRequest の 1 段。CORS・プリフライト・リダイレクト・Origin はエンジンが扱う
    cookieless: bool,    // cookie を送らず、受け取らない
}

impl Guard {
    pub fn new(from: Initiator, dest: &'static str, mode: &'static str, credentials: Credentials) -> Guard {
        Guard {
            from, limit: None, embedder: None, kind: Kind::of(dest), dest, mode, script: None, form: false, credentials, redirect: Redirect::Follow,
            named: Vec::new(), tainting: Tainting::Basic, at: None, forgotten: false, relation: Relation::SameOrigin, engine: false, cookieless: false,
        }
    }

    // ページの移動
    pub fn page(from: Initiator, form: bool) -> Guard {
        Guard { form, ..Guard::new(from, "document", "navigate", Credentials::Include) }
    }

    // 転送された続きから始める
    pub fn resume(&mut self, onward: &Onward, limit: Option<Client>) {
        let relation = relation(&self.from.client, &onward.last);
        self.relation = if relation > onward.relation { relation } else { onward.relation };
        (self.at, self.forgotten, self.limit) = (Some(onward.last.clone()), onward.forgotten, limit);
    }

    // フォームの送信を、転送された url へ続けてよいか
    pub fn forwards(&self, url: &Url) -> bool {
        !self.form || web_url(url).is_some_and(|url| self.from.client.csp.allows_form(&url, true))
    }

    // ここまでに転送された移動を、別の子のタスクへ渡す形にする
    pub fn onward(&self, last: Url, count: u32, to: Visiting) -> Visiting {
        Visiting { form: self.form, from: Some(self.from.clone()), onward: Some(Onward::new(last, count, Some(self))), ..to }
    }

    // iframe の中の移動
    pub fn frame(from: Initiator, embedder: Client, form: bool) -> Guard {
        Guard { form, embedder: Some(embedder), ..Guard::new(from, "iframe", "navigate", Credentials::Include) }
    }

    pub fn sheet(from: Initiator, sheet: &Sheet) -> Guard {
        let mode = if sheet.cors.is_some() { "cors" } else { "no-cors" };
        let script = Some(ScriptMeta { nonce: sheet.nonce.clone(), ..Default::default() });
        Guard { script, ..Guard::new(from, "style", mode, sheet.cors.unwrap_or(Credentials::Include)) }
    }

    // JS の通信。Manual で来るのは、エンジンが 1 段ずつ送る fetch() と XMLHttpRequest
    pub fn script(req: &NetRequest) -> Guard {
        let from = Initiator::new(req.client.clone(), &req.referrer_policy);
        let engine = req.redirect == Redirect::Manual;
        Guard { script: req.script.clone(), redirect: req.redirect, named: req.headers.clone(), engine, ..Guard::new(from, req.dest, req.mode, req.credentials) }
    }

    // cookie を送らず、受け取らない（コネクタの通信）
    pub fn without_cookies(self) -> Guard {
        Guard { cookieless: true, ..self }
    }

    // リダイレクトを追うか（追わないなら 3xx をそのまま返す）
    pub fn follows(&self) -> bool {
        self.redirect != Redirect::Manual
    }

    // <script> の情報（CSP の判定に使う）
    pub fn set_script(&mut self, nonce: &str, integrity: &str) {
        self.script = Some(ScriptMeta { nonce: nonce.into(), integrity: integrity.into(), parser_inserted: true });
    }

    pub fn navigates(&self) -> bool {
        self.mode == "navigate"
    }

    // つなぐ相手を制限する文書（Local Network Access）。トップのページの移動では、断る代わりに利用者へ確認する
    pub fn connector(&self) -> Client {
        self.limit.clone().unwrap_or_else(|| self.embedder.iter().fold(self.from.client.clone(), outer))
    }

    pub fn cors(&self) -> bool {
        self.mode == "cors"
    }

    pub fn origin(&self) -> &str {
        &self.from.client.origin
    }

    // 同じ通信とみなせるものを見分ける名前
    pub fn key(&self) -> (&'static str, &'static str) {
        (self.dest, self.mode)
    }

    // request を送ってよいか確かめ、ヘッダーを行き先に合わせる。リダイレクトのたびにも呼ぶ
    pub fn admit(&mut self, request: &mut Request) -> Result<(), String> {
        let redirected = self.at.is_some();
        let mut url = web_url(&request.url).ok_or(FAILED)?;
        let client = self.embedder.as_ref().unwrap_or(&self.from.client);
        if !self.navigates() || self.embedder.is_some() {
            security::upgrade(client, self.kind, &mut url);
            request.url = Url::parse(&url.href(), None).map_err(|_| FAILED)?;
        }
        if self.navigates() {
            if redirected && url.scheme == "file" || !self.from.may_open(&request.url) {
                return Err("net::ERR_UNKNOWN_URL_SCHEME".into());
            }
            if self.form && !self.from.client.csp.allows_form(&url, redirected) {
                return Err("net::ERR_BLOCKED_BY_CSP".into());
            }
        } else if self.mode == "same-origin" && !client.same_origin(&url) {
            return Err(FAILED.into());
        }
        if !self.navigates() || self.embedder.is_some() {
            security::check(client, self.kind, self.script.as_ref(), self.cors(), &url, redirected)?;
        }
        hsts::upgrade(&mut request.url);
        url = web_url(&request.url).ok_or(FAILED)?;
        if let Some(last) = &self.at
            && !last.same_origin(&request.url)
            && relation(&self.from.client, last) != Relation::SameOrigin
        {
            self.forgotten = true;
        }
        let same = url.scheme == "data" || client.same_origin(&url);
        if !self.navigates() && !(same && self.tainting == Tainting::Basic) {
            self.tainting = if self.mode == "no-cors" { Tainting::Opaque } else { Tainting::Cors };
        }
        let relation = relation(&self.from.client, &request.url);
        if relation > self.relation {
            self.relation = relation;
        }
        self.at = Some(request.url.clone());
        self.mark(request);
        Ok(())
    }

    // Origin・Referer・Sec-Fetch-*
    fn mark(&self, request: &mut Request) {
        let url = request.url.clone();
        let mut set = |name: &str, value: Option<&str>| {
            request.headers.remove(name);
            if let Some(value) = value {
                request.headers.set(name, value.as_bytes());
            }
        };
        let site = match self.relation {
            Relation::SameOrigin => "same-origin",
            Relation::SameSite => "same-site",
            Relation::CrossSite => "cross-site",
        };
        let safe = trustworthy(&url);
        for (name, value) in [("Sec-Fetch-Dest", self.dest), ("Sec-Fetch-Mode", self.mode), ("Sec-Fetch-Site", site)] {
            set(name, safe.then_some(value));
        }
        set("Referer", self.from.referrer(&url).as_deref());
        let asks = self.asks();
        let shown = !self.forgotten && (asks || self.from.shows_origin(&url));
        let needed = asks || !matches!(request.method.as_str(), "GET" | "HEAD");
        if self.engine {
            // Origin はエンジンが付けた（リダイレクトで別の出どころを経た後の "null" も）
            return;
        }
        request.headers.remove("Origin");
        if needed {
            request.headers.set("Origin", if shown { self.origin().as_bytes() } else { b"null" });
        }
    }

    // CORS で許しを求める相手か（エンジンが確かめる通信は、ここでは確かめない）
    fn asks(&self) -> bool {
        !self.engine && self.cors() && self.tainting == Tainting::Cors
    }

    fn sent_origin(&self) -> &str {
        if self.forgotten { "null" } else { self.origin() }
    }

    fn includes(&self) -> bool {
        self.credentials == Credentials::Include
    }

    // どの cookie を扱うか。None なら送らず、受け取らない
    pub fn cookies(&self, request: &Request) -> Option<Scope> {
        if self.cookieless {
            return None;
        }
        if !self.includes() && !(self.credentials == Credentials::SameOrigin && self.tainting == Tainting::Basic) {
            return None;
        }
        let top = self.navigates() && self.embedder.is_none();
        let outer = self.embedder.as_ref().unwrap_or(&self.from.client);
        if !top && !may_store(outer, &request.url) {
            return None;
        }
        if top {
            own_cookies(&request.url)?;
            let cross = relation(&self.from.client, &request.url) == Relation::CrossSite;
            return Some(if !cross { Scope::ALL } else { Scope { strict: false, lax: matches!(request.method.as_str(), "GET" | "HEAD"), keep: true } });
        }
        let cross = far(&self.from.client, &request.url) || self.embedder.as_ref().is_some_and(|client| far(client, &request.url));
        Some(if cross { Scope::CROSS } else { Scope::ALL })
    }

    // 応答（リダイレクトも）を受け取ってよいか（CORS check）
    pub fn accepts(&self, response: &Response) -> bool {
        !self.asks() || security::cors_ok(&crate::net::header_list(response), self.sent_origin(), self.includes())
    }

    // 先に許しを求めるリクエスト（preflight）と、確かめるヘッダーの名前
    pub fn preflight(&self, request: &Request) -> Option<(Request, Vec<String>)> {
        if !self.asks() {
            return None;
        }
        let named: Vec<(String, String)> = self.named.iter().filter(|(name, _)| request.headers.contains(name)).cloned().collect();
        let names = security::preflight(&request.method, &named)?;
        let mut ask = Request::new("OPTIONS", request.url.clone());
        ask.headers.set("Accept", b"*/*");
        ask.headers.set("Access-Control-Request-Method", request.method.as_bytes());
        if !names.is_empty() {
            ask.headers.set("Access-Control-Request-Headers", names.join(",").as_bytes());
        }
        for name in ["User-Agent", "Accept-Language"] {
            if let Some(value) = request.headers.get(name) {
                ask.headers.set(name, value);
            }
        }
        self.mark(&mut ask);
        Some((ask, names))
    }

    pub fn preflight_ok(&self, response: &Response, method: &str, names: &[String]) -> bool {
        security::preflight_ok(response.status, &crate::net::header_list(response), self.sent_origin(), self.includes(), method, names)
    }
}
