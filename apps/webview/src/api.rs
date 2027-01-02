//! JS から Kingy を使うための `kingy` オブジェクト
//!
//! readFile(path) → 文字列か null / readBytes(path, offset, length) → offset から length バイトまでの Uint8Array か null（省くと先頭から終わりまで） / writeFile(path, data) → data が ArrayBuffer・型付き配列・DataView ならそのバイト列、ほかは文字列にして書く。真偽 / appendFile(path, data) → あるファイルの後ろに書き足す。真偽 / remove(path) / rename(from, to) → ファイルを to に移す（to にファイルがあれば置き換える） / createDir(path) → 真偽
//! drives() → 外部の USB メモリ [{ path: "usb1:", label }]。ファイルの関数に "usb1:/a.txt" のように渡すと、その USB メモリを読み書きする
//! disks() → 外部の USB メモリ [{ path: "usb1:", label, model, size }]。FAT32 でないものも含む。size はバイト（Read が要る）
//! format(path, label) → path（"usb1:"）の USB メモリの中身をすべて消して、空の FAT32 にする。カーネルがユーザーに確かめる。うまくいけば null、だめならその理由 drive・size・cancelled・write・same・large（Write が要る）
//! copy(from, to) → 真偽（ファイル 1 つをそのまま写す） / size(path) → ファイルの大きさ（バイト）か null / readDir(path) → [{ name, dir }] か null / open(path) → 0 開いた / 1 関連付けられたアプリがない / 2 開けなかった / 3 開くアプリの権限がない / memory() → { used, total }（KB）
//! openers(path) → path の種類を開けるアプリ [{ name, title, chosen }]。title の順。chosen はユーザーが選んだもの（Read が要る）
//! appIcon(path, size) → アプリのファイルのアイコン（size は 16 か 32。省くと 16。PNG の data URL）か null（Read が要る）
//! ファイルの関数は、app.json の permissions に Read・Write がなければ例外になる
//! apps/ に書けるのは copy・remove だけで、カーネルがユーザーに確かめる（画面のあるときだけ）
//! display() → { width, height, scale } / resolutions() → [{ width, height }] / applyDisplay() → system/config/display.ini のとおりの画面にする。真偽
//! applyLanguage() → system/config/language.ini の言語にする。真偽（applyDisplay・applyLanguage は Settings がなければ例外）
//! applyIme() → system/config/ime.ini と userdict.txt を読み直す（Settings がなければ例外）
//! restartShell() → アプリをすべて終わらせて、シェルを起動し直す（Settings がなければ例外）
//! timeZone（今のタイムゾーンの識別子） / timeZones() → [{ id, offset }]（IANA の識別子と、今の UTC からのオフセット（分）） / setTimeZone(id) → system/config/timezone.ini に書いてそのタイムゾーンにする。真偽（Write・Settings がなければ例外）
//! setTime(ms) → 時計を合わせる（1970 年からのミリ秒。秒に丸める。2000〜2099 年）。真偽（Settings がなければ例外）
//! networkTime(server) → Promise<ミリ秒か null>。NTP サーバーに今の時刻を聞く。時計は変えない（画面のあるときだけ。External がなければ例外）
//! findServices("_ipp._tcp") → Promise<[{ name, address, port, text }] か null>。LAN のサービスを探す（画面のあるときだけ。services.rs）
//! revision() → ファイルや背景、音量が変わるたびに変わる文字列
//! launch(app, argument) → apps/ の app を起動する。真偽（画面のあるときだけ）
//! runFolder(dir) → フォルダ（app.json のあるところ）のアプリを、パッケージにせず app.json の権限で動かす。初めてなら確認が出る。うまくいけば null、だめならその理由（画面のあるときだけ）
//! overlay(rects) → rects（{ x, y, width, height, glass? }。7 つまで）を、ほかのウィンドウより前に表示する（デスクトップだけ。前面でなくても出し、その上のポインターはデスクトップに届く）。glass が真なら後ろをぼかして透かす
//! wallpaper() → デスクトップの背景の画像のパスか null / applyWallpaper(path) → その画像（PNG・JPEG・GIF・WebP）を背景にする。null なら単色。真偽（Write・Settings がなければ例外）
//! touchpad → { settings() → { speed, max, tap }（トラックパッドがなければ null）, set({ speed, tap }) → 省いたものはそのままにして設定し、system/config/touchpad.ini にも書く。真偽（Write・Settings がなければ例外） }
//! wifi → { status() → { state, error, ssid, scanning, scanError, networks: [{ ssid, signal, security }] }, scan(), connect(ssid, password), disconnect() }
//!   state は none（機器がない）・off・connecting・connected・failed。error と scanError は firmware・notFound・password・device か ""。security は open・password・unsupported。
//!   scan・connect・disconnect は始めるだけで、様子は status() で見る。connect と disconnect は system/config/wifi.ini を書く。真偽（Write・Settings がなければ例外）
//! language（"ja" か "en"）/ argument（開くファイル。なければ null）/ exit()（画面のあるときだけ）
//! t(key, vars) → strings/<language>.json の文（なければ en、それもなければ key）。{name} を vars で埋める
//! packageInfo(path) → .kpkg の { name, size, files }（全体のバイト数とデータの数）か null（画面のあるときだけ。unpack.rs）
//! unpack(path, onProgress) → Promise<null か理由>。.kpkg のアプリを apps/ に、データを appdata/<名前>/ に入れる（画面のあるときだけ。unpack.rs）
//! pack(dir, out) → フォルダ（app.json のあるところ）を、フォルダの名前のアプリとして .kpkg にまとめ、out に書く。うまくいけば null、だめならその理由
//! call("app.connector", request) → 返事の文字列。呼べなければ null。request が文字列でなければ JSON にして渡す
//! connector(name, fn) → コネクタ name を受ける関数を登録する（connectors.ts で使う。fn の戻り値が返事）
//! edit(textarea, command, text) → 入力欄に編集を頼む（画面のあるときだけ）。command は undo・redo・cut・copy・paste・selectAll・insert（text を入れる）。
//!   次に描くまでに、フォーカスを移してから行う。結果は input と selectionchange で届く
//! pdf → PDF のページを画素にする（画面のあるときだけ。pdf_pages.rs）
//! audio → 音を鳴らす（画面のあるときだけ。audio.rs）
//! restartInstaller() → インストーラーで再起動する。戻るのは再起動できなかったときで、理由を返す: unavailable（更新の権限がない）・missing（インストーラーがない）・write（画面のあるときだけ。update.rs）
//! dialog({ title, text, icon, buttons: [{ label, value }], default, cancel, field }) → Promise<{ button, text }>（画面のあるときだけ）
//!   画面の中央に出すダイアログ。button は押したボタンの value。cancel は Esc・閉じるボタンで選ぶボタンの番号（省くと最後）、
//!   default は Enter で押すボタンの番号（省くと 0）。icon は "warning" か省く。field を渡すと入力欄を出し、その字が text に入る
//! navigator.clipboard は、Kingy のクリップボードを使う（画面のあるときだけ）。形式は text/plain と image/png
//! shell → シェル（デスクトップのアプリ）だけが使う（ほかのアプリでは失敗する）
//!   windows() → [{ task, app, foreground, minimized, top, fixed, maximized, width }]（窓を開いているアプリ。top はいちばん手前に見えている窓、width は枠を含む幅（画素））
//!   focus(task)（0 ならシェル自身） / minimize(task) / close(task) → 真偽
//!   frame(task, imageData, top, left?, span?) → 窓の枠の絵。前面用と背面用を縦に並べ、それぞれ上の枠の top 行と下の枠の行（左右の枠は上の枠の最後の行の端を伸ばす）
//!   frameStyle({ title, edge, button: [w, h], gap, right, top, close?, effects?, radius? }, imageData) → 枠の寸法（論理）と、タイトルバーのボタンの絵
//!     （行は閉じる・最大化・最小化、列は前面・背面・乗った（前面）・乗った（背面）・押した・使えない（前面）・使えない（背面））。これを渡すと、枠の絵が届くまで窓を出さない
//!   apps() → [{ name, title }]（一覧に出すアプリ） / reserve(height) → 画面の下に height だけ取る（ほかの窓はその上に置く）
//!   netLights() → [0〜2] × 8（TCP の接続。0 使っていない・1 つながっている・2 送受信中） / connections() → [{ app, localPort, address, port }]（使っている TCP の接続。address と port は相手）
//!   battery() → { ac, percent, minutes } か null（minutes は使える残り時間。分からなければ null）
//!   power(restart) → 電源を切るか、再起動する / sleep() → スリープする
//!   screenshot() → PrintScreen か Super+Shift+S で撮った { select, image: ImageData, windows: [{ x, y, width, height }] }（窓は手前から。画素）か null。一度だけ返す
//! tools() → AI が呼べるコネクタ [{ app, name, description, parameters, label, permissions: ["Read", …], appArgument, permissionArgument }]
//!   appArgument が "path" なら、引数 path のフォルダーのアプリを動かすコネクタ。使う権限は、そのアプリの権限のうち permissions にあるもの
//!   permissionArgument が "permissions" なら、引数 permissions（権限名の配列）の権限だけで動くコネクタ。使う権限は、そのうち permissions にあるもの
//! access(permission) → AI にその権限を使わせるか（設定アプリで決める）。"always"・"ask"・"restrict"（Read がなければ例外）
//! preview(dir, steps, { width, height }) → { image, console, permissions }（コネクタだけ。preview.rs）
//!   dir のフォルダー（app.json のあるところ）のアプリを、画面に出さずに動かし、steps（apprun と同じ手順）をしてから絵を撮る。
//!   image は PNG の data URL。アプリの権限は、app.json の権限のうち、このタスクが持ち AI に禁止していないものにする（このタスクの権限もそれだけになる）
//! readPage(url) → { url, title, text }。http・https のページを取ってきて、読める文字にする（コネクタだけ。reader.rs。External がなければ例外）
//! connect(host, port, { tls, certificate }) → Promise<接続>。サーバーと TCP か TLS でつなぐ（画面のあるときだけ。socket.rs。External がなければ例外）
//!   接続は { read() → Promise<Uint8Array か null（相手が送り終わった）>, write(data), startTls({ host, certificate }), close() }
//! ai.send({ system, messages, tools, image }) → 返事を少しずつ返す async iterator（ai.rs。Read・External がなければ例外）
//!   messages は API の messages と同じ形。tools は [{ name, description, parameters }]。image はツールの結果に付ける画像（PNG・JPEG・GIF・WebP）のパス
//!   届くもの: { type: "text", text } / { type: "thinking", on } / { type: "tool", id, name, arguments }。失敗すると例外
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use i3engine_js::builtins;
use i3engine_js::{R, Value, Vm};
use web::binding::str_arg;

const DIR_BUF: usize = 64 << 10;
const DIR_ENTRY: usize = 255 * 3 + 2; // 一覧の 1 件の最大の長さ（名前と / と改行）

// ネイティブ関数は __kingy に置き、使いやすい形には JS で包む
const PRELUDE: &str = r#"(() => {
    const n = globalThis.__kingy;
    delete globalThis.__kingy;
    const finding = new Map(); // findServices で探している途中のもの
    let last = Promise.resolve(); // 最後に始めたものの結果
    // k- 部品。状態は属性にあり、同じ名前のプロパティで読み書きする
    const part = (tag, props) => {
        if (typeof HTMLElement === "undefined") return; // 画面のないとき（コネクタ）
        // focus() できるように、tabindex を付ける（操作しない k-progress は除く）
        class Part extends HTMLElement {
            connectedCallback() {
                if (tag !== "k-progress" && !this.hasAttribute("tabindex")) this.setAttribute("tabindex", "0");
            }
        }
        for (const [name, kind] of Object.entries(props)) {
            Object.defineProperty(Part.prototype, name, {
                get() {
                    const v = this.getAttribute(name);
                    if (kind === "bool") return v !== null;
                    if (kind === "number") return v === null ? 0 : Number(v);
                    if (kind === "index") return v === null ? -1 : Number(v);
                    return v ?? "";
                },
                set(v) {
                    if (kind === "bool" ? !v : kind === "index" && v < 0) this.removeAttribute(name);
                    else this.setAttribute(name, kind === "bool" ? "" : String(v));
                },
            });
        }
        customElements.define(tag, Part);
    };
    part("k-button", { disabled: "bool" });
    part("k-checkbox", { checked: "bool", disabled: "bool" });
    part("k-radio", { checked: "bool", disabled: "bool", name: "string" });
    part("k-slider", { value: "number", min: "number", max: "number", disabled: "bool" });
    part("k-field", { value: "string", disabled: "bool" });
    part("k-textarea", { value: "string", disabled: "bool" });
    part("k-select", { value: "string", disabled: "bool" });
    part("k-progress", { value: "number", max: "number" });
    part("k-list", { selected: "index", disabled: "bool" });
    part("k-webview", { src: "string", url: "string", site: "string", pageTitle: "string", loading: "bool", progress: "number", canGoBack: "bool", canGoForward: "bool", canFind: "bool", blocked: "bool", secure: "string", link: "string", download: "string", downloaded: "number", downloadSize: "number", downloadRate: "number", found: "string", passkey: "string", passkeySite: "string", passkeyCode: "string" });
    if (n.webview && typeof HTMLElement !== "undefined") {
        const view = customElements.get("k-webview").prototype;
        for (const op of ["back", "forward", "reload", "stop", "cancelDownload", "cancelPasskey"]) view[op] = function () { n.webview(this, op, ""); };
        for (const op of ["edit", "find", "findNext", "findPrevious"]) view[op] = function (text = "") { n.webview(this, op, String(text)); };
        view.clearData = function (url) { n.webview(this, "clearData", String(url)); };
        view.navigate = function (url) { n.webview(this, "navigate", String(url)); };
        view.history = function () { return JSON.parse(n.webviewHistory(this)); };
    }
    const load = l => {
        const text = n.strings(l);
        try { return text === null ? {} : JSON.parse(text); } catch { return {}; }
    };
    let language, strings;
    // 言語が変わっていたら、文を読み直す
    const sync = () => {
        const now = n.language();
        if (now === language) return;
        language = now;
        strings = Object.assign(load("en"), language === "en" ? {} : load(language));
    };
    sync();
    globalThis.kingy = Object.freeze({
        readFile: n.readFile,
        readBytes: n.readBytes,
        writeFile: n.writeFile,
        appendFile: n.appendFile,
        remove: n.remove,
        rename: n.rename,
        size: n.size,
        copy: n.copy,
        pack: n.pack,
        createDir: n.createDir,
        drives() {
            return n.drives().split("\n").filter(Boolean).map(line => {
                const [path, label] = line.split("\t");
                return { path, label };
            });
        },
        disks() {
            return n.disks().split("\n").filter(Boolean).map(line => {
                const [path, label, model, size] = line.split("\t");
                return { path, label, model, size: Number(size) };
            });
        },
        format: n.format,
        readDir(path) {
            const list = n.readDir(path);
            if (list === null) return null;
            return list.split("\n").filter(Boolean).map(line => line.endsWith("/") ? { name: line.slice(0, -1), dir: true } : { name: line, dir: false });
        },
        open: n.open,
        openers(path) { return JSON.parse(n.openers(String(path))); },
        appIcon: n.appIcon,
        appTitle: n.appTitle,
        launch: n.launch,
        runFolder: n.runFolder,
        overlay: (rects) => n.overlay(Array.from(rects, (r) => [r.x, r.y, r.width, r.height, r.glass ? 1 : 0].join(" ")).join("\n")),
        display() {
            return JSON.parse(n.display());
        },
        resolutions() {
            return JSON.parse(n.resolutions());
        },
        applyDisplay: n.applyDisplay,
        applyLanguage() {
            const done = n.applyLanguage();
            sync();
            return done;
        },
        applyIme: n.applyIme,
        get timeZone() {
            return n.timeZone();
        },
        timeZones() {
            return n.timeZones().split("\n").filter(Boolean).map(line => {
                const [id, offset] = line.split("\t");
                return { id, offset: Number(offset) };
            });
        },
        setTimeZone: n.setTimeZone,
        setTime: n.setTime,
        networkTime: n.networkTime && (async server => {
            for (;;) {
                const time = n.networkTime(String(server));
                if (time !== undefined) return time;
                await new Promise(resolve => setTimeout(resolve, 20));
            }
        }),
        findServices: n.findServices && (type => {
            // 同じものを続けて探すときは、前に始めた分の結果を待つ。違うものは、1つずつ順に探す
            type = String(type);
            const ask = async () => {
                for (;;) {
                    const found = n.findServices(`${type}.local`);
                    if (found !== undefined) return found;
                    await new Promise(resolve => setTimeout(resolve, 20));
                }
            };
            if (!finding.has(type)) {
                last = last.catch(() => {}).then(ask).finally(() => finding.delete(type));
                finding.set(type, last);
            }
            return finding.get(type).then(JSON.parse);
        }),
        restartShell: n.restartShell,
        revision: n.revision,
        shell: n.shellWindows && Object.freeze({
            windows() {
                return JSON.parse(n.shellWindows());
            },
            focus: task => n.shellWindow(task, "focus"),
            minimize: task => n.shellWindow(task, "minimize"),
            close: task => n.shellWindow(task, "close"),
            frame: (task, image, top, left, span) => n.shellFrame(task, image.data, image.width, top, left || 0, span || 0),
            frameStyle: (layout, image) => n.shellFrameStyle(layout.title, layout.edge, layout.button[0], layout.button[1], layout.gap, layout.right, layout.top, image.data, image.width, layout.close || 0, layout.effects || 0, layout.radius || 0),
            apps() {
                return JSON.parse(n.shellApps());
            },
            reserve: n.shellReserve,
            netLights() {
                return JSON.parse(n.shellNetLights());
            },
            connections() {
                return JSON.parse(n.shellConnections());
            },
            battery() {
                const s = n.shellBattery();
                return s === null ? null : JSON.parse(s);
            },
            power: n.shellPower,
            sleep: n.shellSleep,
            screenshot() {
                const data = n.shellScreenshot();
                if (data === null) return null;
                const head = new DataView(data.buffer);
                const word = i => head.getUint32(i * 4, true);
                const [width, height, count] = [word(1), word(2), word(3)];
                const windows = Array.from({ length: count }, (_, i) => ({ x: word(4 + i * 4), y: word(5 + i * 4), width: word(6 + i * 4), height: word(7 + i * 4) }));
                const pixels = new Uint8ClampedArray(data.buffer, 16 + count * 16, width * height * 4);
                return { select: word(0) === 1, image: new ImageData(pixels, width, height), windows };
            },
        }),
        wallpaper: n.wallpaper,
        applyWallpaper: n.applyWallpaper,
        wifi: Object.freeze({
            status() {
                return JSON.parse(n.wifiStatus());
            },
            scan: n.wifiScan,
            connect(ssid, password = "") {
                return n.wifiConnect(String(ssid), String(password));
            },
            disconnect() {
                return n.wifiConnect("", "");
            },
        }),
        memory() {
            return { used: n.memoryUsed(), total: n.memoryTotal() };
        },
        system() {
            return JSON.parse(n.system());
        },
        readPage: n.readPage && (url => JSON.parse(n.readPage(String(url)))),
        preview: n.preview && ((dir, steps = [], { width = 800, height = 600 } = {}) => JSON.parse(n.preview(String(dir), JSON.stringify(Array.from(steps, String)), Number(width), Number(height)))),
        get language() {
            return language;
        },
        argument: n.argument(),
        exit: n.exit,
        t(key, vars) {
            const s = Object.hasOwn(strings, key) ? String(strings[key]) : String(key);
            return vars ? s.replace(/\{(\w+)\}/g, (m, k) => Object.hasOwn(vars, k) ? String(vars[k]) : m) : s;
        },
        connector: n.connector,
        tools() {
            return JSON.parse(n.tools());
        },
        access: n.access,
        ai: Object.freeze({
            send({ system = "", messages = [], tools = [] } = {}) {
                const queue = [];
                let wake = null;
                let over = false;
                const list = tools.map(t => ({ name: String(t.name), description: String(t.description ?? ""), parameters: typeof t.parameters === "string" ? t.parameters : JSON.stringify(t.parameters ?? { type: "object", properties: {} }) }));
                const id = n.aiSend(String(system), JSON.stringify(messages), JSON.stringify(list), s => {
                    queue.push(JSON.parse(s));
                    if (wake) {
                        const w = wake;
                        wake = null;
                        w();
                    }
                });
                return {
                    [Symbol.asyncIterator]() {
                        return this;
                    },
                    async next() {
                        while (queue.length === 0) {
                            if (over) return { value: undefined, done: true };
                            await new Promise(r => (wake = r));
                        }
                        const e = queue.shift();
                        if (e.type === "done") {
                            over = true;
                            return { value: undefined, done: true };
                        }
                        if (e.type === "error") {
                            over = true;
                            throw new Error(e.message);
                        }
                        return { value: e, done: false };
                    },
                    async return() {
                        over = true;
                        n.aiCancel(id);
                        if (wake) {
                            const w = wake;
                            wake = null;
                            w();
                        }
                        return { value: undefined, done: true };
                    },
                };
            },
        }),
        call(name, request = "") {
            return n.call(String(name), typeof request === "string" ? request : JSON.stringify(request));
        },
        edit: n.edit,
        dialog: n.dialog && (({ title = document.title, text = "", icon = "", buttons = [], default: first = 0, cancel = buttons.length - 1, field } = {}) => {
            const list = Array.from(buttons, b => ({ label: String(b.label), value: b.value }));
            if (list.length === 0) throw new TypeError("kingy.dialog: buttons must not be empty");
            return new Promise(resolve => {
                n.dialog(String(title), String(text), String(icon), list.map(b => b.label).join("\n"), Number(first), Number(cancel), field === undefined ? null : String(field), (index, typed) => resolve({ button: list[index].value, text: typed }));
            });
        }),
        update: n.update && ((server, onProgress = () => {}) => new Promise(resolve => n.update(String(server), resolve, onProgress))),
        cancelUpdate: n.cancelUpdate,
        packageInfo: n.packageInfo && (path => {
            const s = n.packageInfo(String(path));
            return s === null ? null : JSON.parse(s);
        }),
        unpack: n.unpack && ((path, onProgress = () => {}) => new Promise(resolve => n.unpack(String(path), resolve, onProgress))),
        updateServer: n.updateServer,
        connect: n.socketOpen && ((host, port, { tls = false, certificate = "" } = {}) => {
            // start に渡した関数が (理由, 値) で呼ばれるのを待つ
            const wait = start => new Promise((resolve, reject) => start((reason, value) => {
                if (reason === null) resolve(value);
                else reject(Object.assign(new Error(reason), value === null ? {} : { certificate: value }));
            }));
            let id;
            const connection = Object.freeze({
                read: () => wait(done => n.socketRead(id, done)),
                write: data => wait(done => n.socketWrite(id, data, done)).then(() => {}),
                startTls: ({ host: name = host, certificate = "" } = {}) => wait(done => n.socketSecure(id, String(name), String(certificate), done)).then(() => {}),
                close: () => n.socketClose(id),
            });
            return wait(done => { id = n.socketOpen(String(host), Number(port), Boolean(tls), String(certificate), done); }).then(() => connection);
        }),
        restartInstaller: n.restartInstaller,
        pdf: n.pdfOpen && Object.freeze({
            open: (path, password = "") => n.pdfOpen(String(path), String(password)),
            pages() {
                const s = n.pdfPages();
                return s === null ? null : JSON.parse(s).map(([width, height]) => ({ width, height }));
            },
            render: (page, scale, x, y, width, height) => n.pdfRender(page, scale, x, y, width, height),
        }),
        touchpad: Object.freeze({
            settings() {
                const s = n.touchpad();
                return s === null ? null : JSON.parse(s);
            },
            set({ speed, tap } = {}) {
                const now = this.settings();
                return now !== null && n.setTouchpad(speed ?? now.speed, tap ?? now.tap);
            },
        }),
        keyboard: Object.freeze({
            settings: () => JSON.parse(n.keyboard()),
            set({ layout, swap } = {}) {
                const now = this.settings();
                return n.setKeyboard(String(layout ?? now.layout), swap ?? now.swap);
            },
        }),
        audio: n.audioOpen && Object.freeze({
            open: n.audioOpen,
            play: n.audioPlay,
            pause: n.audioPause,
            seek: n.audioSeek,
            state() {
                const s = n.audioState();
                return s === null ? null : JSON.parse(s);
            },
            channels() {
                const s = n.audioChannels();
                return s === null ? null : JSON.parse(s);
            },
            volume() {
                return JSON.parse(n.volume());
            },
            setVolume: n.setVolume,
            save: n.saveVolume,
        }),
    });
    // navigator.clipboard（Clipboard API）。中身は Kingy のクリップボード
    if (n.readClipboard && typeof Navigator !== "undefined") {
        const FORMATS = { "text/plain": 0, "image/png": 1 }; // kingy::ClipFormat
        const PNG = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        const denied = message => new DOMException(message, "NotAllowedError");
        const formatOf = type => (Object.hasOwn(FORMATS, type) ? FORMATS[type] : -1);
        const contents = new WeakMap(); // ClipboardItem → 形式と、中身の Promise の組
        const own = item => {
            const found = contents.get(item);
            if (!found) throw new TypeError("Illegal invocation");
            return found;
        };
        const STYLES = ["unspecified", "inline", "attachment"];
        const toBlob = (data, type) => (data instanceof Blob ? data : new Blob([String(data)], { type }));
        class ClipboardItem {
            #types;
            #style;
            constructor(items, options = {}) {
                if (arguments.length < 1) throw new TypeError("Failed to construct 'ClipboardItem': 1 argument required, but only 0 present.");
                if (items === null || (typeof items !== "object" && typeof items !== "function")) throw new TypeError("Failed to construct 'ClipboardItem': The provided value is not of type 'record'.");
                const entries = Object.entries(items).map(([type, data]) => [type, Promise.resolve(data)]);
                if (entries.length === 0) throw new TypeError("Failed to construct 'ClipboardItem': Empty dictionary argument.");
                const style = options?.presentationStyle === undefined ? "unspecified" : String(options.presentationStyle);
                if (!STYLES.includes(style)) throw new TypeError(`Failed to construct 'ClipboardItem': The provided value '${style}' is not a valid enum value of type PresentationStyle.`);
                for (const [, data] of entries) data.catch(() => {});
                contents.set(this, new Map(entries));
                this.#types = Object.freeze(entries.map(([type]) => type));
                this.#style = style;
            }
            get presentationStyle() {
                return this.#style;
            }
            get types() {
                return this.#types;
            }
            async getType(type) {
                const data = own(this).get(String(type));
                if (!data) throw new DOMException("The type was not found", "NotFoundError");
                return toBlob(await data, String(type));
            }
            static supports(type) {
                return formatOf(String(type)) >= 0;
            }
        }
        let making = true;
        class Clipboard extends EventTarget {
            constructor() {
                if (!making) throw new TypeError("Illegal constructor");
                super();
            }
            async read() {
                const items = {};
                for (const type of Object.keys(FORMATS)) {
                    const data = n.readClipboard(FORMATS[type]);
                    if (data !== null) items[type] = new Blob([data], { type });
                }
                return Object.keys(items).length ? [new ClipboardItem(items)] : [];
            }
            async readText() {
                const data = n.readClipboard(FORMATS["text/plain"]);
                return data === null ? "" : new TextDecoder().decode(data);
            }
            async write(data) {
                if (arguments.length < 1) throw new TypeError("Failed to execute 'write' on 'Clipboard': 1 argument required, but only 0 present.");
                const items = Array.from(data);
                if (!items.every(item => contents.has(item))) throw new TypeError("Failed to execute 'write' on 'Clipboard': Failed to convert value to 'ClipboardItem'.");
                if (items.length > 1) throw denied("Support for multiple ClipboardItems is not implemented.");
                const list = [];
                for (const [type, value] of items.length ? contents.get(items[0]) : []) {
                    if (formatOf(type) < 0) throw denied(`Type ${type} not supported on write.`);
                    const blob = toBlob(await value, type);
                    if (blob.type !== type) throw denied(`Type ${type} does not match the blob's type ${blob.type}`);
                    const bytes = await blob.bytes();
                    if (type === "image/png" && !PNG.every((byte, i) => bytes[i] === byte)) throw new DOMException("Failed to read or decode ClipboardItemData for type image/png.", "DataError");
                    list.push([FORMATS[type], bytes]);
                }
                if (!list.length) list.push([FORMATS["text/plain"], new Uint8Array(0)]);
                list.forEach(([format, bytes], i) => {
                    if (!n.writeClipboard(format, bytes, i > 0)) throw denied("Write permission denied.");
                });
            }
            async writeText(data) {
                if (arguments.length < 1) throw new TypeError("Failed to execute 'writeText' on 'Clipboard': 1 argument required, but only 0 present.");
                if (!n.writeClipboard(FORMATS["text/plain"], new TextEncoder().encode(String(data)), false)) throw denied("Write permission denied.");
            }
        }
        const clipboard = new Clipboard();
        making = false;
        for (const [name, type] of Object.entries({ Clipboard, ClipboardItem })) {
            Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
            Object.defineProperty(globalThis, name, { value: type, writable: true, configurable: true });
        }
        Object.defineProperty(Navigator.prototype, "clipboard", { get() { return clipboard; }, enumerable: true, configurable: true });
    }
})();"#;

// このタスクが permission を持っているか。持たない権限の要るシステムコールを呼ぶと止められるので、先に確かめる
static PERMISSIONS: Static<Option<u8>> = Static(UnsafeCell::new(None)); // drop_permissions のほかでは変わらない

pub fn allowed(permission: kingy::Permission) -> bool {
    *PERMISSIONS.get().get_or_insert_with(kingy::permissions) & permission as u8 != 0
}

// このタスクの権限を keep にあるものだけにする（戻せない）
pub(crate) fn drop_permissions(keep: u8) {
    *PERMISSIONS.get() = Some(kingy::drop_permissions(keep));
}

static PREVIEW: Static<bool> = Static(UnsafeCell::new(false));

// kingy.preview でアプリを動かしている（console をファイルに書かない、電源を切らせない）
pub fn previewing() -> bool {
    *PREVIEW.get()
}

pub(crate) fn set_previewing() {
    *PREVIEW.get() = true;
}

// permission がなければ、JS の例外にする
pub(crate) fn require(vm: &mut Vm, permission: kingy::Permission) -> R<()> {
    if allowed(permission) {
        return Ok(());
    }
    let name = permission_name(permission);
    let proto = vm.intr.error_proto;
    Err(vm.make_error(proto, &alloc::format!("missing permission: {name}")))
}

fn read_file(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let Some(size) = kingy::read_file(&path, &mut []) else { return Ok(Value::NULL) };
    let mut data = vec![0u8; size];
    if kingy::read_file(&path, &mut data).is_none() {
        return Ok(Value::NULL);
    }
    Ok(vm.new_str(&String::from_utf8_lossy(&data)))
}

fn read_bytes(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let offset = usize_arg(vm, args, 1)?;
    let length = if builtins::arg(args, 2).is_undefined() { usize::MAX } else { usize_arg(vm, args, 2)? };
    let Some(size) = kingy::read_file(&path, &mut []) else { return Ok(Value::NULL) };
    let length = length.min(size.saturating_sub(offset));
    let (array, data) = builtins::typed::new_uint8(vm, length)?;
    let read = kingy::read_file_at(&path, offset, builtins::typed::mem_mut(data, length));
    Ok(if read == Some(length) { array } else { Value::NULL })
}

fn write_file(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    write_with(vm, args, kingy::write_file)
}

fn append_file(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    write_with(vm, args, kingy::append_file)
}

fn write_with(vm: &mut Vm, args: &[Value], write: fn(&str, &[u8]) -> Option<()>) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    let path = str_arg(vm, args, 0)?;
    // ArrayBuffer・型付き配列・DataView はバイト列のまま、ほかは文字にして UTF-8 で書く
    if builtins::typed::bytes_ptr(vm, builtins::arg(args, 1)).is_some() {
        return Ok(Value::bool(write(&path, bytes_arg(vm, args, 1)).is_some()));
    }
    let text = str_arg(vm, args, 1)?;
    Ok(Value::bool(write(&path, text.as_bytes()).is_some()))
}

fn size(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    Ok(match kingy::read_file(&path, &mut []) {
        Some(size) => vm.number(size as f64),
        None => Value::NULL,
    })
}

fn copy(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    require(vm, kingy::Permission::Write)?;
    let from = str_arg(vm, args, 0)?;
    let to = str_arg(vm, args, 1)?;
    let Some(size) = kingy::read_file(&from, &mut []) else { return Ok(Value::FALSE) };
    let mut data = Vec::new();
    if data.try_reserve_exact(size).is_err() {
        return Ok(Value::FALSE);
    }
    data.resize(size, 0);
    let done = kingy::read_file(&from, &mut data).is_some()
        && match app_name(&to) {
            Some(name) => kingy::install_app(name, &data),
            None => kingy::write_file(&to, &data),
        }
        .is_some();
    Ok(Value::bool(done))
}

// apps/ の直下のパスなら、アプリの名前
fn app_name(path: &str) -> Option<&str> {
    let (dir, name) = path.trim_start_matches('/').split_once('/')?;
    (dir.eq_ignore_ascii_case("apps") && !name.is_empty() && !name.contains('/')).then_some(name)
}

fn remove(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    let path = str_arg(vm, args, 0)?;
    let done = match app_name(&path) {
        Some(name) => kingy::remove_app(name),
        None => kingy::delete(&path),
    };
    Ok(Value::bool(done.is_some()))
}

fn rename(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    let from = str_arg(vm, args, 0)?;
    let to = str_arg(vm, args, 1)?;
    Ok(Value::bool(kingy::rename(&from, &to).is_some()))
}

fn drives(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let mut buf = [0u8; 512];
    let size = kingy::drives(&mut buf).unwrap_or(0).min(buf.len());
    Ok(vm.new_str(&String::from_utf8_lossy(&buf[..size])))
}

fn disks(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let mut buf = [0u8; 512];
    let size = kingy::disks(&mut buf).unwrap_or(0).min(buf.len());
    Ok(vm.new_str(&String::from_utf8_lossy(&buf[..size])))
}

fn format(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    let path = str_arg(vm, args, 0)?;
    let label = str_arg(vm, args, 1)?;
    Ok(match kingy::format_drive(&path, &label) {
        Some(0) => Value::NULL,
        Some(1) => vm.new_str("size"),
        Some(2) => vm.new_str("cancelled"),
        Some(4) => vm.new_str("same"),
        Some(5) => vm.new_str("large"),
        Some(_) => vm.new_str("write"),
        None => vm.new_str("drive"),
    })
}

fn create_dir(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    let path = str_arg(vm, args, 0)?;
    Ok(Value::bool(kingy::create_dir(&path).is_some()))
}

// 1 行に 1 つ。ディレクトリは末尾に "/"
fn read_dir(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let mut size = DIR_BUF;
    loop {
        let mut buf = vec![0u8; size];
        let Some(entries) = kingy::read_dir(&path, &mut buf) else { return Ok(Value::NULL) };
        let mut list = String::new();
        for entry in entries {
            list.push_str(entry.name);
            if entry.dir {
                list.push('/');
            }
            list.push('\n');
        }
        // 残りに 1 件が入らないなら、途中で切れたかもしれない
        if list.len() + DIR_ENTRY <= size {
            return Ok(vm.new_str(&list));
        }
        size *= 2;
    }
}

// アプリのファイル（先頭が KNGY のヘッダ）の、今の言語の名前。なければ null
fn app_title(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    Ok(title_of(&path).map_or(Value::NULL, |title| vm.new_str(&title)))
}

fn title_of(path: &str) -> Option<String> {
    let mut head = [0u8; package::HEADER_SIZE];
    if kingy::read_file_at(path, 0, &mut head) != Some(head.len()) || &head[..4] != b"KNGY" || head[4] != package::VERSION {
        return None;
    }
    let language = (kingy::language() == kingy::Language::Japanese) as usize;
    let title = Some(package::name_in(&head, language)).filter(|t| !t.is_empty()).unwrap_or(package::name_in(&head, 0));
    (!title.is_empty()).then(|| String::from(title))
}

// path の種類を開けるアプリ。ユーザーが選んだものは、file_types になくても入れる
fn openers(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let (mut list, mut chosen) = (vec![0u8; 8192], vec![0u8; 8192]);
    let mut apps: Vec<(&str, String)> = kingy::openers(&path, &mut list).map(|(name, title)| (name, String::from(title))).collect();
    let chosen = kingy::chosen_opener(&path, &mut chosen).unwrap_or("");
    if !chosen.is_empty() && !apps.iter().any(|(name, _)| *name == chosen) {
        apps.push((chosen, title_of(&alloc::format!("apps/{chosen}")).unwrap_or_else(|| String::from(chosen))));
    }
    apps.sort_by(|a, b| a.1.cmp(&b.1)); // カーネルが返す順は、ディスクに置いた順で変わる
    let items: Vec<String> = apps.iter().map(|(name, title)| alloc::format!(r#"{{"name":{},"title":{},"chosen":{}}}"#, json_str(name), json_str(title), *name == chosen)).collect();
    Ok(vm.new_str(&alloc::format!("[{}]", items.join(","))))
}

// アプリのファイル（先頭が KNGY のヘッダ）の size（16 か 32）のアイコンを、PNG の data URL にする。なければ null
fn app_icon(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let size = match args.get(1) {
        Some(&v) if !v.is_nullish() && vm.to_number(v)? == 32.0 => 32,
        _ => 16,
    };
    let mut head = [0u8; package::HEADER_SIZE];
    if kingy::read_file_at(&path, 0, &mut head) != Some(head.len()) || &head[..4] != b"KNGY" || head[4] != package::VERSION {
        return Ok(Value::NULL);
    }
    let Some((at, len)) = package::icon_at(&head, size).filter(|&(_, len)| len <= 64 << 10) else { return Ok(Value::NULL) };
    let mut png = vec![0u8; len];
    if kingy::read_file_at(&path, at, &mut png) != Some(len) || !package::is_icon(&png, size) {
        return Ok(Value::NULL);
    }
    let mut url = String::from("data:image/png;base64,");
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in png.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                url.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                url.push('=');
            }
        }
    }
    Ok(vm.new_str(&url))
}

fn open(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let path = str_arg(vm, args, 0)?;
    Ok(Value::smi(match kingy::open(&path) {
        Ok(()) => 0,
        Err(kingy::OpenError::NoApp) => 1,
        Err(kingy::OpenError::Denied) => 3,
        Err(_) => 2,
    }))
}

static OVERLAY: Static<Vec<([f64; 4], bool)>> = Static(UnsafeCell::new(Vec::new()));

fn overlay(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let text = str_arg(vm, args, 0)?;
    *OVERLAY.get() = text
        .lines()
        .filter_map(|line| {
            let mut values = line.split(' ').filter_map(|value| value.parse().ok());
            Some(([values.next()?, values.next()?, values.next()?, values.next()?], values.next() == Some(1.0)))
        })
        .collect();
    Ok(Value::UNDEFINED)
}

// kingy.overlay で指定された矩形（CSS px）と、透かすかどうか
pub fn overlays() -> &'static [([f64; 4], bool)] {
    OVERLAY.get()
}

// 別の文書を開いたら、前の指定は捨てる
pub fn clear_overlays() {
    OVERLAY.get().clear();
}

fn launch(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let name = str_arg(vm, args, 0)?;
    let argument = match args.get(1) {
        Some(&v) if !v.is_nullish() => str_arg(vm, args, 1)?,
        _ => Default::default(),
    };
    Ok(Value::bool(kingy::launch(&name, &argument).is_ok()))
}

fn memory_used(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(Value::smi((kingy::memory().0 >> 10) as i32))
}

fn memory_total(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(Value::smi((kingy::memory().1 >> 10) as i32))
}

// { arch, cpu, usb, sound, network, ip, build, version, storage: { used, total } }。storage は KB で、読めなければ null
fn system(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = [0u8; 256];
    let info = kingy::system_info(&mut buf);
    let arch = if cfg!(target_arch = "x86") { "x86" } else { "x86_64" };
    let quote = |text: &str| alloc::format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
    let storage = match allowed(kingy::Permission::Read).then(kingy::disk_usage).flatten() {
        Some((used, total)) => alloc::format!(r#"{{"used":{},"total":{}}}"#, used >> 10, total >> 10),
        None => String::from("null"),
    };
    Ok(vm.new_str(&alloc::format!(
        r#"{{"arch":"{arch}","cpu":{},"usb":{},"sound":{},"network":{},"ip":{},"build":{},"version":{},"storage":{storage}}}"#,
        quote(info.cpu), quote(info.usb), quote(info.sound), quote(info.network), quote(info.ip), quote(info.build), quote(info.version)
    )))
}

fn display(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let (r, scale) = kingy::display();
    Ok(vm.new_str(&alloc::format!(r#"{{"width":{},"height":{},"scale":{scale}}}"#, r.width, r.height)))
}

fn resolutions(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = [kingy::Resolution { width: 0, height: 0 }; 64];
    let list: Vec<String> = kingy::resolutions(&mut buf).iter().map(|r| alloc::format!(r#"{{"width":{},"height":{}}}"#, r.width, r.height)).collect();
    Ok(vm.new_str(&alloc::format!("[{}]", list.join(","))))
}

fn apply_display(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Settings)?;
    Ok(Value::bool(kingy::apply_display().is_some()))
}

fn apply_language(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Settings)?;
    Ok(Value::bool(kingy::apply_language().is_some()))
}

fn apply_ime(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Settings)?;
    kingy::apply_ime();
    Ok(Value::UNDEFINED)
}

fn restart_shell(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Settings)?;
    kingy::restart_shell();
    Ok(Value::FALSE) // 戻るのは失敗したとき
}

// Date の Local をカーネルのタイムゾーンにする
pub(crate) fn sync_time_zone() {
    let mut buf = [0u8; 64];
    let name = kingy::timezone(&mut buf).filter(|name| !name.is_empty()).unwrap_or("UTC");
    builtins::tz::set_default(name);
}

fn time_zone(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(vm.new_str(builtins::tz::default_id()))
}

// IANA の識別子（primary）ごとに「識別子 TAB 今のオフセット（分）」の行
fn time_zones(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let now = (builtins::date::now() / 1000.0) as i64;
    let mut text = String::new();
    for i in 0..builtins::tz::name_count() {
        let zone = builtins::tz::zone_of(i);
        if builtins::tz::name(i) == builtins::tz::primary(zone) {
            text.push_str(&alloc::format!("{}\t{}\n", builtins::tz::name(i), builtins::tz::offset_at(zone, now) / 60));
        }
    }
    Ok(vm.new_str(&text))
}

fn set_time_zone(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    require(vm, kingy::Permission::Settings)?;
    let id = str_arg(vm, args, 0)?;
    let Some(i) = builtins::tz::lookup(&id) else { return Ok(Value::FALSE) };
    let name = builtins::tz::primary(builtins::tz::zone_of(i));
    let text = alloc::format!("timezone={name}\n");
    kingy::create_dir("system"); // すでにあれば何も起きない
    kingy::create_dir("system/config");
    let done = kingy::write_file("system/config/timezone.ini", text.as_bytes()).is_some() && kingy::apply_timezone().is_some();
    if done {
        sync_time_zone();
    }
    Ok(Value::bool(done))
}

fn set_time(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Settings)?;
    let ms = vm.to_number(builtins::arg(args, 0))?;
    let done = ms >= 0.0 && kingy::set_time(((ms + 500.0) / 1000.0) as u64).is_some();
    crate::live::check_clock();
    Ok(Value::bool(done))
}

// 聞いている途中なら undefined、分からなければ null
fn network_time(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::External)?;
    let server = str_arg(vm, args, 0)?;
    Ok(match kingy::network_time(&server) {
        None => Value::UNDEFINED,
        Some(None) => Value::NULL,
        Some(Some(ms)) => vm.number(ms as f64),
    })
}

const WIFI: &str = "system/config/wifi.ini";

fn wifi_status(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let quote = |text: &str| alloc::format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
    let mut buf = [0u8; kingy::WIFI_STATUS_MAX];
    let Some(status) = kingy::wifi_status(&mut buf) else {
        return Ok(vm.new_str(r#"{"state":"none","error":"","ssid":"","scanning":false,"scanError":"","networks":[]}"#));
    };
    let networks: Vec<String> = status
        .networks()
        .map(|n| alloc::format!(r#"{{"ssid":{},"signal":{},"security":{}}}"#, quote(n.ssid), n.signal, quote(n.security)))
        .collect();
    Ok(vm.new_str(&alloc::format!(
        r#"{{"state":{},"error":{},"ssid":{},"scanning":{},"scanError":{},"networks":[{}]}}"#,
        quote(status.state), quote(status.error), quote(status.ssid), status.scanning, quote(status.scan_error), networks.join(",")
    )))
}

fn wifi_scan(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    Ok(Value::bool(kingy::wifi_scan().is_some()))
}

// ssid が空なら、設定を消して切る
fn wifi_connect(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    require(vm, kingy::Permission::Settings)?;
    let ssid = str_arg(vm, args, 0)?;
    let password = str_arg(vm, args, 1)?;
    if [&ssid, &password].iter().any(|text| text.contains(['\r', '\n'])) {
        return Ok(Value::FALSE);
    }
    let text = if ssid.is_empty() { String::new() } else { alloc::format!("ssid={ssid}\npassword={password}\n") };
    kingy::create_dir("system"); // すでにあれば何も起きない
    kingy::create_dir("system/config");
    Ok(Value::bool(kingy::write_file(WIFI, text.as_bytes()).is_some() && kingy::apply_wifi().is_some()))
}

// 背景の画像のパスは wallpaper.ini に置く（デスクトップのアプリが描く）
const WALLPAPER_INI: &str = "system/config/wallpaper.ini";

fn revision(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(vm.new_str(&alloc::format!("{}", kingy::revision())))
}

fn touchpad(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let Some(pad) = kingy::touchpad() else { return Ok(Value::NULL) };
    Ok(vm.new_str(&alloc::format!(r#"{{"speed":{},"max":{},"tap":{}}}"#, pad.speed, pad.max, pad.tap)))
}

fn set_touchpad(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    require(vm, kingy::Permission::Settings)?;
    let Some(now) = kingy::touchpad() else { return Ok(Value::FALSE) };
    let speed = vm.to_number(builtins::arg(args, 0))?;
    let speed = if speed.is_finite() { speed.clamp(1.0, f64::from(now.max)) as u8 } else { now.speed };
    let tap = vm.to_boolean(builtins::arg(args, 1));
    Ok(Value::bool(kingy::set_touchpad(speed, tap).is_some()))
}

fn keyboard(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let now = kingy::keyboard_settings();
    Ok(vm.new_str(&alloc::format!(r#"{{"layout":"{}","swap":{}}}"#, if now.jis { "jis" } else { "us" }, now.swap)))
}

fn set_keyboard(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    require(vm, kingy::Permission::Settings)?;
    let layout = vm.to_string(builtins::arg(args, 0))?;
    let jis = match vm.to_rust(layout).as_str() {
        "us" => false,
        "jis" => true,
        _ => return Ok(Value::FALSE),
    };
    let swap = vm.to_boolean(builtins::arg(args, 1));
    Ok(Value::bool(kingy::set_keyboard(kingy::KeyboardSettings { jis, swap }).is_some()))
}

fn wallpaper(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = [0u8; 512];
    let size = kingy::read_file(WALLPAPER_INI, &mut buf).unwrap_or(0).min(buf.len());
    let text = String::from_utf8_lossy(&buf[..size]);
    let path = text.lines().find_map(|line| line.trim().strip_prefix("path=")).map(str::trim).filter(|path| !path.is_empty());
    Ok(path.map_or(Value::NULL, |path| vm.new_str(path)))
}

fn apply_wallpaper(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Write)?;
    require(vm, kingy::Permission::Settings)?;
    let path = match args.first() {
        Some(&v) if !v.is_nullish() => Some(str_arg(vm, args, 0)?),
        _ => None,
    };
    let done = path.as_deref().is_none_or(is_image);
    let ini = alloc::format!("path={}\n", path.as_deref().unwrap_or(""));
    let done = done && kingy::write_file(WALLPAPER_INI, ini.as_bytes()).is_some();
    Ok(Value::bool(done))
}

fn is_image(path: &str) -> bool {
    let Some(size) = kingy::read_file(path, &mut []) else { return false };
    let mut data = vec![0u8; size];
    kingy::read_file(path, &mut data).is_some() && image::size(&data).is_some()
}

fn language(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(vm.new_str(if kingy::language() == kingy::Language::Japanese { "ja" } else { "en" }))
}

fn argument(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    // test.json を流すときの印は、アプリには見せない
    Ok(match kingy::argument().filter(|_| crate::test::requested().is_none()) {
        Some(path) => vm.new_str(path),
        None => Value::NULL,
    })
}

fn exit(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    web::Page::flush_storage(vm);
    if *EXIT.get() == Exit::Later {
        *EXIT.get() = Exit::Asked;
        return Ok(Value::UNDEFINED);
    }
    kingy::exit(0)
}

// 子のタスクがあれば、書いている途中のものを受け取ってから終わる（view.rs）
#[derive(PartialEq)]
enum Exit {
    Now,
    Later,
    Asked,
}

static EXIT: Static<Exit> = Static(UnsafeCell::new(Exit::Now));

pub(crate) fn exit_later() {
    if *EXIT.get() == Exit::Now {
        *EXIT.get() = Exit::Later;
    }
}

pub(crate) fn exiting() -> bool {
    *EXIT.get() == Exit::Asked
}

pub(crate) struct Static<T>(pub(crate) UnsafeCell<T>);
unsafe impl<T> Sync for Static<T> {} // 最初のスレッドだけが触る

impl<T> Static<T> {
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn get(&self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

// strings/ を探すフォルダ（"apps/demo/" のように / で終わる）
static BASE: Static<String> = Static(UnsafeCell::new(String::new()));
// 登録されたコネクタ（名前, persistent の番号）
static CONNECTORS: Static<Vec<(String, usize)>> = Static(UnsafeCell::new(Vec::new()));

fn strings(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let language = str_arg(vm, args, 0)?;
    if !language.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
        return Ok(Value::NULL);
    }
    let path = alloc::format!("{}strings/{}.json", BASE.get(), language);
    Ok(match crate::net::read_local(&path) {
        Some(bytes) => vm.new_str(&String::from_utf8_lossy(&bytes)),
        None => Value::NULL,
    })
}

// dir の下のファイルを、dir から見たパスで集める
pub(crate) fn collect(dir: &str, rel: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let path = if rel.is_empty() { String::from(dir) } else { alloc::format!("{dir}/{rel}") };
    let mut buf = vec![0u8; DIR_BUF];
    let entries = kingy::read_dir(&path, &mut buf).ok_or_else(|| alloc::format!("cannot read {path}"))?;
    let entries: Vec<(String, bool)> = entries.map(|e| (String::from(e.name), e.dir)).collect();
    for (name, dir_entry) in entries {
        if name.starts_with('.') {
            continue;
        }
        let rel = if rel.is_empty() { name } else { alloc::format!("{rel}/{name}") };
        if dir_entry {
            collect(dir, &rel, files)?;
        } else {
            let file = alloc::format!("{dir}/{rel}");
            let size = kingy::read_file(&file, &mut []).ok_or_else(|| alloc::format!("cannot read {file}"))?;
            if size > package::MAX_SIZE {
                return Err(alloc::format!("{rel} is too large"));
            }
            let mut body = vec![0; size];
            kingy::read_file(&file, &mut body).ok_or_else(|| alloc::format!("cannot read {file}"))?;
            files.push((rel, body));
        }
    }
    Ok(())
}

fn pack_dir(dir: &str, out: &str) -> Result<(), String> {
    let dir = dir.trim().trim_end_matches('/');
    let name = dir.rsplit('/').next().unwrap_or("");
    if !kpkg::valid_name(name) {
        return Err(alloc::format!("bad app name: {name}"));
    }
    let mut files = Vec::new();
    collect(dir, "", &mut files)?;
    let app = package::pack(&files)?;
    let size = u32::try_from(app.len()).map_err(|_| String::from("the app is too large"))?;
    let mut bytes = kpkg::table(name, size, &[]).map_err(|_| alloc::format!("the app is larger than {} bytes", kpkg::APP_MAX))?;
    bytes.extend_from_slice(&app);
    kingy::write_file(out, &bytes).ok_or_else(|| alloc::format!("cannot write {out}"))
}

fn pack(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    require(vm, kingy::Permission::Write)?;
    let dir = str_arg(vm, args, 0)?;
    let out = str_arg(vm, args, 1)?;
    Ok(match pack_dir(&dir, &out) {
        Ok(()) => Value::NULL,
        Err(e) => vm.new_str(&e),
    })
}

// フォルダーのまま、app.json の権限で動かす（作っている途中の確認）。パッケージにできなければ、その理由を返す
fn run_folder(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let dir = str_arg(vm, args, 0)?;
    let dir = dir.trim().trim_end_matches('/');
    let mut files = Vec::new();
    let checked = collect(dir, "", &mut files).and_then(|()| package::pack(&files));
    Ok(match checked {
        Ok(app) => match kingy::run_folder(&alloc::format!("{dir}/index.html"), package::app_permissions(&app)) {
            Ok(()) => Value::NULL,
            Err(()) => vm.new_str("not started"),
        },
        Err(e) => vm.new_str(&e),
    })
}

// kingy.edit で頼まれた編集
pub enum Command {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Insert(String),
}

static EDITS: Static<Vec<(engine::NodeId, Command)>> = Static(UnsafeCell::new(Vec::new()));

fn edit(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(node) = web::binding::node_of(vm, builtins::arg(args, 0)) else {
        return Err(vm.type_error("kingy.edit: the first argument must be an element"));
    };
    let command = match str_arg(vm, args, 1)?.as_str() {
        "undo" => Command::Undo,
        "redo" => Command::Redo,
        "cut" => Command::Cut,
        "copy" => Command::Copy,
        "paste" => Command::Paste,
        "selectAll" => Command::SelectAll,
        "insert" => Command::Insert(str_arg(vm, args, 2)?),
        other => return Err(vm.type_error(&alloc::format!("kingy.edit: unknown command {other}"))),
    };
    EDITS.get().push((node, command));
    Ok(Value::UNDEFINED)
}

// 頼まれた編集を、頼まれた順に取り出す
pub fn take_edits() -> Vec<(engine::NodeId, Command)> {
    core::mem::take(EDITS.get())
}

// ダイアログの答え（ボタンの番号、入力欄の字）を呼び出し元に返す
pub type DialogCallback = alloc::boxed::Box<dyn FnOnce(&mut crate::frame::Frame, usize, &str)>;

pub struct DialogRequest {
    pub title: String,
    pub text: String,
    pub warning: bool,
    pub buttons: Vec<String>,
    pub default: usize,
    pub cancel: usize,
    pub field: Option<String>,
    pub callback: DialogCallback,
}

static DIALOGS: Static<Vec<DialogRequest>> = Static(UnsafeCell::new(Vec::new()));

fn dialog(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let title = str_arg(vm, args, 0)?;
    let text = str_arg(vm, args, 1)?;
    let warning = match str_arg(vm, args, 2)?.as_str() {
        "" => false,
        "warning" => true,
        other => return Err(vm.type_error(&alloc::format!("kingy.dialog: unknown icon {other}"))),
    };
    let buttons: Vec<String> = str_arg(vm, args, 3)?.split('\n').map(String::from).collect();
    let index = |vm: &mut Vm, at: usize| -> R<usize> {
        let n = vm.to_number(builtins::arg(args, at))?;
        if !(n >= 0.0 && (n as usize) < buttons.len()) {
            return Err(vm.type_error("kingy.dialog: default and cancel must be button indexes"));
        }
        Ok(n as usize)
    };
    let (default, cancel) = (index(vm, 4)?, index(vm, 5)?);
    let field = builtins::arg(args, 6);
    let field = if field == Value::NULL { None } else { Some(str_arg(vm, args, 6)?) };
    let callback = builtins::arg(args, 7);
    if !vm.is_callable(callback) {
        return Err(vm.type_error("kingy.dialog: callback must be a function"));
    }
    let id = vm.persist(callback);
    let callback: DialogCallback = alloc::boxed::Box::new(move |frame, button, text| {
        if let Some(live) = frame.live.as_mut() {
            answer_dialog(live.vm(), id, button, text);
        }
    });
    DIALOGS.get().push(DialogRequest { title, text, warning, buttons, default, cancel, field, callback });
    Ok(Value::UNDEFINED)
}

pub fn take_dialogs() -> Vec<DialogRequest> {
    core::mem::take(DIALOGS.get())
}

// <k-webview> に頼まれたこと
pub enum WebviewOp {
    Navigate(String),
    Back,
    Forward,
    Reload,
    Stop,
    CancelDownload,
    CancelPasskey(u64), // State::passkey_id。アプリから頼むときは 0 で、出しているものをやめる
    ClearData(String),  // URL のサイトの cookie、localStorage、sessionStorage を消して、読み込み直す
    Edit(String),       // undo・redo・cut・copy・paste・selectAll
    Find(Find, String), // ページの中の字を探す
}

#[derive(Clone, Copy, PartialEq)]
pub enum Find {
    Here, // 今の所から（打つたびに）
    Next,
    Previous,
}

static WEBVIEW_OPS: Static<Vec<(engine::NodeId, WebviewOp)>> = Static(UnsafeCell::new(Vec::new()));
static HISTORIES: Static<Vec<(engine::NodeId, String)>> = Static(UnsafeCell::new(Vec::new()));

fn webview(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(node) = web::binding::node_of(vm, builtins::arg(args, 0)) else {
        return Err(vm.type_error("k-webview: not an element"));
    };
    let op = match str_arg(vm, args, 1)?.as_str() {
        "navigate" => WebviewOp::Navigate(str_arg(vm, args, 2)?),
        "back" => WebviewOp::Back,
        "forward" => WebviewOp::Forward,
        "reload" => WebviewOp::Reload,
        "cancelDownload" => WebviewOp::CancelDownload,
        "cancelPasskey" => WebviewOp::CancelPasskey(0),
        "clearData" => WebviewOp::ClearData(str_arg(vm, args, 2)?),
        "edit" => WebviewOp::Edit(str_arg(vm, args, 2)?),
        "find" => WebviewOp::Find(Find::Here, str_arg(vm, args, 2)?),
        "findNext" => WebviewOp::Find(Find::Next, str_arg(vm, args, 2)?),
        "findPrevious" => WebviewOp::Find(Find::Previous, str_arg(vm, args, 2)?),
        _ => WebviewOp::Stop,
    };
    WEBVIEW_OPS.get().push((node, op));
    Ok(Value::UNDEFINED)
}

fn webview_history(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(node) = web::binding::node_of(vm, builtins::arg(args, 0)) else {
        return Err(vm.type_error("k-webview: not an element"));
    };
    let json = HISTORIES.get().iter().find(|(n, _)| *n == node).map_or("[]", |(_, json)| json.as_str());
    let json = String::from(json);
    Ok(web::binding::js_str(vm, &json))
}

pub fn take_webview_ops() -> Vec<(engine::NodeId, WebviewOp)> {
    core::mem::take(WEBVIEW_OPS.get())
}

// history() が返すもの（JSON の配列）を置く。None なら消す
pub fn set_history(node: engine::NodeId, json: Option<String>) {
    let list = HISTORIES.get();
    list.retain(|(n, _)| *n != node);
    if let Some(json) = json {
        list.push((node, json));
    }
}

// ダイアログの答えをページに渡す
fn answer_dialog(vm: &mut Vm, callback: usize, button: usize, text: &str) {
    let f = vm.persistent[callback];
    vm.roots.push(f);
    let text = vm.new_str(text);
    vm.roots.push(text);
    web::window::call_callback(vm, f, &[Value::smi(button as i32), text]);
    vm.roots.pop();
    vm.roots.pop();
    vm.release(callback);
}

fn json_str(text: &str) -> String {
    alloc::format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn shell_windows(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = [0u8; 4096];
    let list: Vec<String> = kingy::windows(&mut buf)
        .map(|w| {
            alloc::format!(
                r#"{{"task":{},"app":{},"foreground":{},"minimized":{},"top":{},"fixed":{},"maximized":{},"width":{}}}"#,
                w.task, json_str(w.app), w.foreground, w.minimized, w.top, w.fixed, w.maximized, w.width
            )
        })
        .collect();
    Ok(vm.new_str(&alloc::format!("[{}]", list.join(","))))
}

fn shell_window(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let task = vm.to_number(builtins::arg(args, 0))?;
    let op = match str_arg(vm, args, 1)?.as_str() {
        "focus" => kingy::WindowOp::Focus,
        "minimize" => kingy::WindowOp::Minimize,
        "close" => kingy::WindowOp::Close,
        _ => return Ok(Value::FALSE),
    };
    Ok(Value::bool(task.is_finite() && task >= 0.0 && kingy::window(task as usize, op).is_some()))
}

// 型付き配列の中身（次に確保するまでの間だけ有効）
fn bytes_arg(vm: &Vm, args: &[Value], i: usize) -> &'static [u8] {
    builtins::typed::bytes_ptr(vm, builtins::arg(args, i)).map_or(&[], |(p, n)| builtins::typed::mem(p, n))
}

pub(crate) fn usize_arg(vm: &mut Vm, args: &[Value], i: usize) -> R<usize> {
    let v = vm.to_number(builtins::arg(args, i))?;
    Ok(if v.is_finite() && v >= 0.0 { v as usize } else { 0 })
}

fn shell_frame(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let (task, width, top) = (usize_arg(vm, args, 0)?, usize_arg(vm, args, 2)?, usize_arg(vm, args, 3)?);
    // Convert numbers before borrowing the typed array: conversion may run JS.
    let (left, span) = (usize_arg(vm, args, 4)? as u32, usize_arg(vm, args, 5)? as u32);
    let image = bytes_arg(vm, args, 1);
    Ok(Value::bool(kingy::set_frame_with_target(task, image, width, top, left, span).is_some()))
}

fn shell_frame_style(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let mut n = [0u8; 7];
    for (i, v) in n.iter_mut().enumerate() {
        *v = usize_arg(vm, args, i)?.min(255) as u8;
    }
    let layout = kingy::FrameLayout { title: n[0], edge: n[1], button: (n[2], n[3]), gap: n[4], right: n[5], top: n[6], radius: usize_arg(vm, args, 11)?.min(255) as u8 };
    let width = usize_arg(vm, args, 8)?;
    let (close, effects) = (usize_arg(vm, args, 9)? as u8, usize_arg(vm, args, 10)? as u8);
    let image = bytes_arg(vm, args, 7);
    Ok(Value::bool(kingy::set_frame_effects(&layout, image, width, close, effects).is_some()))
}

fn shell_apps(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = vec![0u8; 8192];
    let list: Vec<String> = kingy::apps(&mut buf).map(|(name, title)| alloc::format!(r#"{{"name":{},"title":{}}}"#, json_str(name), json_str(title))).collect();
    Ok(vm.new_str(&alloc::format!("[{}]", list.join(","))))
}

fn shell_reserve(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let height = vm.to_number(builtins::arg(args, 0))?;
    Ok(Value::bool(height.is_finite() && height >= 0.0 && kingy::reserve_area(height as usize).is_some()))
}

fn shell_net_lights(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let lights: Vec<String> = kingy::net_lights().iter().map(|light| alloc::format!("{light}")).collect();
    Ok(vm.new_str(&alloc::format!("[{}]", lights.join(","))))
}

fn shell_connections(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = [0u8; 2048];
    let list: Vec<String> = kingy::connections(&mut buf)
        .map(|c| alloc::format!(r#"{{"app":{},"localPort":{},"address":{},"port":{}}}"#, json_str(c.app), c.local_port, json_str(c.address), c.port))
        .collect();
    Ok(vm.new_str(&alloc::format!("[{}]", list.join(","))))
}

fn shell_battery(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    Ok(match kingy::battery() {
        Some(b) => {
            let minutes = b.minutes.map_or("null".into(), |m| alloc::format!("{m}"));
            vm.new_str(&alloc::format!(r#"{{"ac":{},"percent":{},"minutes":{minutes}}}"#, b.ac, b.percent))
        }
        None => Value::NULL,
    })
}

fn shell_power(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    if previewing() {
        return Ok(Value::FALSE);
    }
    let restart = vm.to_boolean(builtins::arg(args, 0));
    kingy::power(if restart { kingy::Power::Restart } else { kingy::Power::Shutdown })
}

fn shell_sleep(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    if !previewing() {
        kingy::sleep_computer();
    }
    Ok(Value::UNDEFINED)
}

// readClipboard(format) → クリップボードの中身（Uint8Array）か null
fn read_clipboard(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let format = clip_format(vm, args)?;
    let size = kingy::read_clipboard_as(format, &mut []).unwrap_or(0);
    if size == 0 {
        return Ok(Value::NULL);
    }
    let (array, data) = builtins::typed::new_uint8(vm, size)?;
    kingy::read_clipboard_as(format, builtins::typed::mem_mut(data, size));
    Ok(array)
}

// writeClipboard(format, bytes, keep) → 真偽
fn write_clipboard(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let format = clip_format(vm, args)?;
    let keep = vm.to_boolean(builtins::arg(args, 2));
    Ok(Value::bool(kingy::write_clipboard_as(format, bytes_arg(vm, args, 1), keep)))
}

fn clip_format(vm: &mut Vm, args: &[Value]) -> R<kingy::ClipFormat> {
    Ok(if usize_arg(vm, args, 0)? == 0 { kingy::ClipFormat::Text } else { kingy::ClipFormat::Png })
}

// shellScreenshot() → キーで撮った画面の控え（kingy::screenshot の形の Uint8Array）か null
fn shell_screenshot(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let size = kingy::screenshot(&mut []);
    if size == 0 {
        return Ok(Value::NULL);
    }
    let (array, data) = builtins::typed::new_uint8(vm, size)?;
    Ok(if kingy::screenshot(builtins::typed::mem_mut(data, size)) == size { array } else { Value::NULL })
}

const REPLY_MAX: usize = 1 << 20;

fn call(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let name = str_arg(vm, args, 0)?;
    let request = str_arg(vm, args, 1)?;
    let mut buf = vec![0u8; REPLY_MAX];
    let Some(size) = kingy::call(&name, request.as_bytes(), &mut buf) else { return Ok(Value::NULL) };
    if size > REPLY_MAX {
        return Err(vm.range_error("kingy.call: the reply is too large"));
    }
    Ok(vm.new_str(&String::from_utf8_lossy(&buf[..size])))
}

pub(crate) fn permission_name(permission: kingy::Permission) -> &'static str {
    match permission {
        kingy::Permission::Read => "Read",
        kingy::Permission::Write => "Write",
        kingy::Permission::External => "External",
        kingy::Permission::Settings => "Settings",
    }
}

const MAX_TOOLS: usize = 64;

fn tools(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut buf = vec![0u8; MAX_TOOLS * kingy::TOOL_SIZE];
    let quote = |out: &mut String, s: &str| ai::json::quote(out, s);
    let mut out = String::from("[");
    for (i, tool) in kingy::tools(&mut buf).enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"app\":");
        quote(&mut out, tool.app);
        out.push_str(",\"name\":");
        quote(&mut out, tool.name);
        out.push_str(",\"description\":");
        quote(&mut out, tool.description);
        out.push_str(",\"parameters\":");
        quote(&mut out, tool.parameters);
        out.push_str(",\"label\":");
        quote(&mut out, tool.label);
        out.push_str(",\"permissions\":[");
        let names: Vec<String> = kingy::Permission::ALL.into_iter().filter(|&p| tool.permissions & p as u8 != 0).map(|p| alloc::format!("\"{}\"", permission_name(p))).collect();
        out.push_str(&names.join(","));
        out.push_str(if tool.app_argument { "],\"appArgument\":\"path\"" } else { "],\"appArgument\":null" });
        out.push_str(if tool.permission_argument { ",\"permissionArgument\":\"permissions\"}" } else { ",\"permissionArgument\":null}" });
    }
    out.push(']');
    Ok(vm.new_str(&out))
}

fn access(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let name = str_arg(vm, args, 0)?;
    let Some(permission) = kingy::Permission::ALL.into_iter().find(|&p| permission_name(p) == name) else {
        return Err(vm.type_error(&alloc::format!("kingy.access: unknown permission {name}")));
    };
    Ok(vm.new_str(kingy::access(permission).name()))
}

fn connector(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let name = str_arg(vm, args, 0)?;
    let f = builtins::arg(args, 1);
    if !vm.is_callable(f) {
        return Err(vm.type_error("kingy.connector: the second argument must be a function"));
    }
    let handle = vm.persist(f);
    let list = CONNECTORS.get();
    match list.iter_mut().find(|(n, _)| *n == name) {
        Some(entry) => entry.1 = handle,
        None => list.push((name, handle)),
    }
    Ok(Value::UNDEFINED)
}

// 登録されたコネクタの関数
pub fn connector_fn(vm: &Vm, name: &str) -> Option<Value> {
    CONNECTORS.get().iter().find(|(n, _)| n == name).map(|&(_, h)| vm.persistent[h])
}

// 文書のスクリプトを動かす前に呼ぶ。base は strings/ を探すフォルダ（/ で終わる）。page は画面のあるとき
pub fn install(vm: &mut Vm, base: &str, page: bool) {
    sync_time_zone();
    *BASE.get() = String::from(base);
    let shape = vm.intr.plain_shape;
    let natives = vm.new_object(shape);
    vm.roots.push(natives);
    builtins::method(vm, natives, "readFile", 1, read_file);
    builtins::method(vm, natives, "readBytes", 3, read_bytes);
    builtins::method(vm, natives, "writeFile", 2, write_file);
    builtins::method(vm, natives, "appendFile", 2, append_file);
    builtins::method(vm, natives, "remove", 1, remove);
    builtins::method(vm, natives, "rename", 2, rename);
    builtins::method(vm, natives, "size", 1, size);
    builtins::method(vm, natives, "copy", 2, copy);
    builtins::method(vm, natives, "pack", 2, pack);
    builtins::method(vm, natives, "createDir", 1, create_dir);
    builtins::method(vm, natives, "readDir", 1, read_dir);
    builtins::method(vm, natives, "drives", 0, drives);
    builtins::method(vm, natives, "disks", 0, disks);
    builtins::method(vm, natives, "format", 2, format);
    builtins::method(vm, natives, "open", 1, open);
    builtins::method(vm, natives, "openers", 1, openers);
    builtins::method(vm, natives, "appIcon", 1, app_icon);
    builtins::method(vm, natives, "appTitle", 1, app_title);
    builtins::method(vm, natives, "memoryUsed", 0, memory_used);
    builtins::method(vm, natives, "memoryTotal", 0, memory_total);
    builtins::method(vm, natives, "system", 0, system);
    builtins::method(vm, natives, "display", 0, display);
    builtins::method(vm, natives, "resolutions", 0, resolutions);
    builtins::method(vm, natives, "applyDisplay", 0, apply_display);
    builtins::method(vm, natives, "applyLanguage", 0, apply_language);
    builtins::method(vm, natives, "applyIme", 0, apply_ime);
    builtins::method(vm, natives, "restartShell", 0, restart_shell);
    builtins::method(vm, natives, "timeZone", 0, time_zone);
    builtins::method(vm, natives, "timeZones", 0, time_zones);
    builtins::method(vm, natives, "setTimeZone", 1, set_time_zone);
    builtins::method(vm, natives, "setTime", 1, set_time);
    builtins::method(vm, natives, "wifiStatus", 0, wifi_status);
    builtins::method(vm, natives, "wifiScan", 0, wifi_scan);
    builtins::method(vm, natives, "wifiConnect", 2, wifi_connect);
    builtins::method(vm, natives, "wallpaper", 0, wallpaper);
    builtins::method(vm, natives, "touchpad", 0, touchpad);
    builtins::method(vm, natives, "setTouchpad", 2, set_touchpad);
    builtins::method(vm, natives, "keyboard", 0, keyboard);
    builtins::method(vm, natives, "setKeyboard", 2, set_keyboard);
    builtins::method(vm, natives, "revision", 0, revision);
    builtins::method(vm, natives, "applyWallpaper", 1, apply_wallpaper);
    builtins::method(vm, natives, "language", 0, language);
    builtins::method(vm, natives, "argument", 0, argument);
    if page {
        builtins::method(vm, natives, "networkTime", 1, network_time);
        builtins::method(vm, natives, "findServices", 1, crate::services::find);
        builtins::method(vm, natives, "exit", 0, exit);
        builtins::method(vm, natives, "launch", 2, launch);
        builtins::method(vm, natives, "runFolder", 1, run_folder);
        builtins::method(vm, natives, "overlay", 1, overlay);
        builtins::method(vm, natives, "edit", 3, edit);
        builtins::method(vm, natives, "dialog", 8, dialog);
        builtins::method(vm, natives, "webview", 3, webview);
        builtins::method(vm, natives, "webviewHistory", 1, webview_history);
        builtins::method(vm, natives, "readClipboard", 1, read_clipboard);
        builtins::method(vm, natives, "shellWindows", 0, shell_windows);
        builtins::method(vm, natives, "shellWindow", 2, shell_window);
        builtins::method(vm, natives, "shellApps", 0, shell_apps);
        builtins::method(vm, natives, "shellReserve", 1, shell_reserve);
        builtins::method(vm, natives, "shellNetLights", 0, shell_net_lights);
        builtins::method(vm, natives, "shellConnections", 0, shell_connections);
        builtins::method(vm, natives, "shellBattery", 0, shell_battery);
        builtins::method(vm, natives, "shellFrame", 6, shell_frame);
        builtins::method(vm, natives, "shellFrameStyle", 12, shell_frame_style);
        builtins::method(vm, natives, "shellPower", 1, shell_power);
        builtins::method(vm, natives, "shellSleep", 0, shell_sleep);
        builtins::method(vm, natives, "shellScreenshot", 0, shell_screenshot);
        builtins::method(vm, natives, "writeClipboard", 3, write_clipboard);
        crate::audio::install(vm, natives);
        crate::update::install(vm, natives);
        crate::unpack::install(vm, natives);
        crate::socket::install(vm, natives);
        crate::pdf_pages::install(vm, natives);
    } else {
        crate::reader::install(vm, natives);
        crate::preview::install(vm, natives);
    }
    builtins::method(vm, natives, "strings", 1, strings);
    builtins::method(vm, natives, "connector", 2, connector);
    builtins::method(vm, natives, "call", 2, call);
    builtins::method(vm, natives, "tools", 0, tools);
    builtins::method(vm, natives, "access", 1, access);
    crate::ai::install(vm, natives, page);
    let global = vm.global;
    vm.put_str(global, "__kingy", natives, i3engine_js::shape::WRITABLE | i3engine_js::shape::CONFIGURABLE);
    vm.roots.pop();
    if page {
        web::Page::run_script(vm, PRELUDE, "kingy");
    } else if let Err(e) = vm.eval_script(PRELUDE, "kingy") {
        panic!("{e}");
    }
}
