// PDF を見る画面。読むのと描くのは pdf クレート、画面は pdf_view.html で、ここはその間をつなぐ
use crate::{download, live};
use alloc::format;
use alloc::rc::{Rc, Weak};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell, UnsafeCell};
use i3engine_js::builtins::{self, typed};
use i3engine_js::shape::{CONFIGURABLE, WRITABLE};
use i3engine_js::{R, Value, Vm};
use pdf::{Document, Error, Source, Target};

pub const MAX_SIZE: usize = 64 << 20; // Web から受け取りながら開く大きさの上限。超えれば、保存するか聞く

const UNREADABLE: (&str, &str) = ("Could not read the file", "ファイルを読めませんでした");

pub struct Viewer {
    source: Rc<Source>,
    doc: RefCell<Result<Document, Error>>,
    save: Option<String>, // Web から開いたら、保存するときの名前
    pub place: Cell<Option<u32>>, // 見ている所（ページの番号 × 1000 ＋ ページの中の割合）。まだ決まっていなければ None
}

// 開いている画面。JS には番号で渡す
struct Shown(UnsafeCell<Vec<(u32, Weak<Viewer>)>>);
unsafe impl Sync for Shown {} // アプリは1つの流れでしか動かない
static SHOWN: Shown = Shown(UnsafeCell::new(Vec::new()));

impl Viewer {
    pub fn open(source: Source, save: Option<String>, place: Option<u32>) -> Rc<Viewer> {
        let source = Rc::new(source);
        let doc = RefCell::new(open(&source, ""));
        Rc::new(Viewer { source, doc, save, place: Cell::new(place) })
    }

    // PDF に書かれた題名
    fn title(&self) -> String {
        self.doc.borrow().as_ref().map(|doc| crate::page::escape(&doc.title())).unwrap_or_default()
    }

    /// 画面の HTML。name（HTML に直したもの）は、題名がないときに使う
    pub fn page(&self, name: &str) -> String {
        let title = self.title();
        let title = if title.is_empty() { name } else { title.as_str() };
        let mut html = String::from(include_str!("pdf_view.html"));
        let words = [
            ("title", title),
            ("previous", kingy::tr("Previous page", "前のページ")),
            ("next", kingy::tr("Next page", "次のページ")),
            ("page", kingy::tr("Page", "ページ")),
            ("smaller", kingy::tr("Zoom out", "縮小")),
            ("larger", kingy::tr("Zoom in", "拡大")),
            ("fit", kingy::tr("Fit width", "幅に合わせる")),
            ("save", kingy::tr("Save", "保存")),
            ("saved", kingy::tr("Saved", "保存しました")),
            ("unsaved", kingy::tr("Could not save the file", "保存できませんでした")),
            ("password", kingy::tr("Password:", "パスワード:")),
            ("wrong", kingy::tr("The password is incorrect", "パスワードが違います")),
            ("open", kingy::tr("Open", "開く")),
            ("rough", kingy::tr("Some images are shown at reduced quality", "粗く表示している画像があります")),
            ("unreadable", kingy::tr(UNREADABLE.0, UNREADABLE.1)),
            ("missing", kingy::tr("Some images cannot be displayed", "表示できない画像があります")),
        ];
        for (key, word) in words {
            html = html.replace(&format!("{{{{{key}}}}}"), word);
        }
        html
    }

    fn info(&self) -> String {
        let savable = self.save.is_some();
        let doc = self.doc.borrow();
        let doc = match &*doc {
            Ok(doc) => doc,
            Err(Error::Password) => return format!(r#"{{"locked":true,"savable":{savable}}}"#),
            Err(error) => {
                let message = match error {
                    Error::Unreadable => kingy::tr(UNREADABLE.0, UNREADABLE.1),
                    Error::Unknown => kingy::tr("This PDF uses an unsupported kind of encryption", "対応していない方法で暗号化されているため開けません"),
                    _ => kingy::tr("This PDF is damaged and cannot be opened", "PDF が壊れているため開けません"),
                };
                return format!(r#"{{"error":{},"savable":{savable}}}"#, crate::page::json_str(message));
            }
        };
        let sizes: Vec<String> = (0..doc.pages()).map(|i| doc.size(i)).map(|(w, h)| format!("[{w},{h}]")).collect();
        let place = self.place.get().map_or(String::from("null"), |place| format!("{place}"));
        let title = crate::page::json_str(&doc.title());
        format!(r#"{{"sizes":[{}],"place":{place},"title":{title},"savable":{savable}}}"#, sizes.join(","))
    }

    fn links(&self, page: usize) -> String {
        let links = self.doc.borrow().as_ref().map(|doc| doc.links(page)).unwrap_or_default();
        let list = links.iter().map(|link| {
            let [x, y, w, h] = link.rect;
            let target = match &link.target {
                Target::Url(url) => format!(r#""url":{}"#, crate::page::json_str(url)),
                Target::Page(page, top) => format!(r#""page":{page},"top":{top}"#),
            };
            format!(r#"{{"rect":[{x},{y},{w},{h}],{target}}}"#)
        });
        format!("[{}]", list.collect::<Vec<_>>().join(","))
    }
}

pub(crate) fn open(source: &Rc<Source>, password: &str) -> Result<Document, Error> {
    Document::open(source.clone(), password, |name| crate::styled::read_font(name))
}

fn viewer(vm: &mut Vm, args: &[Value]) -> R<Option<Rc<Viewer>>> {
    let id = number(vm, args, 0)? as u32;
    let shown = unsafe { &*SHOWN.0.get() };
    Ok(shown.iter().find(|(shown, _)| *shown == id).and_then(|(_, viewer)| viewer.upgrade()))
}

pub(crate) fn number(vm: &mut Vm, args: &[Value], at: usize) -> R<f64> {
    vm.to_number(builtins::arg(args, at))
}

fn info(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::NULL) };
    Ok(vm.new_str(&viewer.info()))
}

fn links(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let page = number(vm, args, 1)? as usize;
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::NULL) };
    Ok(vm.new_str(&viewer.links(page)))
}

// (画面, パスワード) → 開けたか
fn unlock(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let password = vm.to_rust_string(builtins::arg(args, 1))?;
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::FALSE) };
    let doc = open(&viewer.source, &password);
    let opened = !matches!(doc, Err(Error::Password));
    *viewer.doc.borrow_mut() = doc;
    Ok(Value::bool(opened))
}

// (画面, ページ, 1 pt の画素数, 左, 上, 幅, 高さ) → picture_object。ファイルを読めなければ null
// 描く範囲は、ページの左上からの画素で、省けば全体
fn render(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let (page, scale) = (number(vm, args, 1)? as usize, number(vm, args, 2)? as f32);
    let area = if args.len() > 3 {
        let mut area = [0; 4];
        for (i, v) in area.iter_mut().enumerate() {
            *v = number(vm, args, 3 + i)? as u32;
        }
        Some(area)
    } else {
        None
    };
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::NULL) };
    let picture = viewer.doc.borrow_mut().as_mut().ok().and_then(|doc| doc.render(page, scale, area));
    let Some(picture) = picture else { return Ok(Value::NULL) };
    picture_object(vm, &picture)
}

// { data: RGBA, width, missing: 描けないものがあったか, rough: 粗い画像があるか }
pub(crate) fn picture_object(vm: &mut Vm, picture: &pdf::Picture) -> R<Value> {
    let size = picture.rgba.len();
    let (array, data) = typed::new_uint8(vm, size)?;
    typed::mem_mut(data, size).copy_from_slice(&picture.rgba);
    let shape = vm.intr.plain_shape;
    vm.roots.push(array);
    let out = vm.new_object(shape);
    vm.roots.pop();
    let all = WRITABLE | CONFIGURABLE;
    vm.put_str(out, "data", array, all);
    vm.put_str(out, "width", Value::smi(picture.width as i32), all);
    vm.put_str(out, "missing", Value::bool(picture.missing), all);
    vm.put_str(out, "rough", Value::bool(picture.rough), all);
    Ok(out)
}

fn save(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::bool(false)) };
    let saved = viewer.save.as_ref().and_then(|name| download::save(name, &viewer.source.get(0, usize::MAX)));
    Ok(Value::bool(saved.is_some()))
}

fn place(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let place = number(vm, args, 1)? as u32;
    if let Some(viewer) = viewer(vm, args)? {
        viewer.place.set(Some(place));
    }
    Ok(Value::UNDEFINED)
}

/// 画面の JS が使う関数を __pdf に置く（画面の JS が受け取って消す）
pub fn install(live: &mut live::Live, viewer: &Rc<Viewer>) {
    let shown = unsafe { &mut *SHOWN.0.get() };
    shown.retain(|(_, viewer)| viewer.strong_count() > 0);
    let id = shown.iter().map(|(id, _)| id + 1).max().unwrap_or(0);
    shown.push((id, Rc::downgrade(viewer)));
    let vm = live.vm();
    let shape = vm.intr.plain_shape;
    let natives = vm.new_object(shape);
    vm.roots.push(natives);
    builtins::method(vm, natives, "info", 1, info);
    builtins::method(vm, natives, "links", 2, links);
    builtins::method(vm, natives, "unlock", 2, unlock);
    builtins::method(vm, natives, "render", 3, render);
    builtins::method(vm, natives, "save", 1, save);
    builtins::method(vm, natives, "place", 2, place);
    vm.put_str(natives, "id", Value::smi(id as i32), WRITABLE | CONFIGURABLE);
    let global = vm.global;
    vm.put_str(global, "__pdf", natives, WRITABLE | CONFIGURABLE);
    vm.roots.pop();
}
