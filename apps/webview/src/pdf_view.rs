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
use pdf::{Document, Error, Target};

pub const MAX_SIZE: usize = 64 << 20; // 開ける大きさの上限

pub struct Viewer {
    doc: RefCell<Document>,
    save: Option<String>, // Web から開いたら、保存するときの名前
    pub place: Cell<Option<u32>>, // 見ている所（ページの番号 × 1000 ＋ ページの中の割合）。まだ決まっていなければ None
}

// 開いている画面。JS には番号で渡す
struct Shown(UnsafeCell<Vec<(u32, Weak<Viewer>)>>);
unsafe impl Sync for Shown {} // アプリは1つの流れでしか動かない
static SHOWN: Shown = Shown(UnsafeCell::new(Vec::new()));

impl Viewer {
    pub fn open(data: Vec<u8>, save: Option<String>, place: Option<u32>) -> Result<Rc<Viewer>, String> {
        let doc = Document::open(data, |name| crate::styled::read_font(name)).map_err(|error| {
            String::from(match error {
                Error::Password => kingy::tr("This PDF needs a password, which is not supported", "パスワードの付いた PDF は開けません"),
                Error::NotPdf | Error::Broken => kingy::tr("This PDF is damaged and cannot be opened", "PDF が壊れているため開けません"),
            })
        })?;
        Ok(Rc::new(Viewer { doc: RefCell::new(doc), save, place: Cell::new(place) }))
    }

    /// 画面の HTML。name（HTML に直したもの）は、題名がないときに使う
    pub fn page(&self, name: &str) -> String {
        let title = self.doc.borrow().title();
        let title = if title.is_empty() { String::from(name) } else { crate::page::escape(&title) };
        let mut html = String::from(include_str!("pdf_view.html"));
        let words = [
            ("title", title.as_str()),
            ("previous", kingy::tr("Previous page", "前のページ")),
            ("next", kingy::tr("Next page", "次のページ")),
            ("page", kingy::tr("Page", "ページ")),
            ("smaller", kingy::tr("Zoom out", "縮小")),
            ("larger", kingy::tr("Zoom in", "拡大")),
            ("fit", kingy::tr("Fit width", "幅に合わせる")),
            ("save", kingy::tr("Save", "保存")),
            ("saved", kingy::tr("Saved", "保存しました")),
            ("unsaved", kingy::tr("Could not save the file", "保存できませんでした")),
            ("missing", kingy::tr("Some images cannot be displayed", "表示できない画像があります")),
        ];
        for (key, word) in words {
            html = html.replace(&format!("{{{{{key}}}}}"), word);
        }
        html
    }

    fn info(&self) -> String {
        let doc = self.doc.borrow();
        let sizes: Vec<String> = (0..doc.pages()).map(|i| doc.size(i)).map(|(w, h)| format!("[{w},{h}]")).collect();
        let place = self.place.get().map_or(String::from("null"), |place| format!("{place}"));
        format!(r#"{{"sizes":[{}],"place":{place},"savable":{}}}"#, sizes.join(","), self.save.is_some())
    }

    fn links(&self, page: usize) -> String {
        let links = self.doc.borrow().links(page);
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

fn viewer(vm: &mut Vm, args: &[Value]) -> R<Option<Rc<Viewer>>> {
    let id = number(vm, args, 0)? as u32;
    let shown = unsafe { &*SHOWN.0.get() };
    Ok(shown.iter().find(|(shown, _)| *shown == id).and_then(|(_, viewer)| viewer.upgrade()))
}

fn number(vm: &mut Vm, args: &[Value], at: usize) -> R<f64> {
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

// (画面, ページ, 1 pt の画素数) → { data: RGBA, width, missing: 描けないものがあったか }
fn render(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let (page, scale) = (number(vm, args, 1)? as usize, number(vm, args, 2)? as f32);
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::NULL) };
    let Some(picture) = viewer.doc.borrow_mut().render(page, scale) else { return Ok(Value::NULL) };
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
    Ok(out)
}

fn save(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let Some(viewer) = viewer(vm, args)? else { return Ok(Value::bool(false)) };
    let saved = viewer.save.as_ref().and_then(|name| download::save(name, viewer.doc.borrow().data()));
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
    builtins::method(vm, natives, "render", 3, render);
    builtins::method(vm, natives, "save", 1, save);
    builtins::method(vm, natives, "place", 2, place);
    vm.put_str(natives, "id", Value::smi(id as i32), WRITABLE | CONFIGURABLE);
    let global = vm.global;
    vm.put_str(global, "__pdf", natives, WRITABLE | CONFIGURABLE);
    vm.roots.pop();
}
