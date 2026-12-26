// kingy.pdf: アプリから USB メモリの PDF を開いて、ページを画素にする。開いておけるのは 1 つ
//
// pdfOpen(path, password) → null（開けた）か、開けなかった理由: read（読めない）・password（要るか、違う）・unsupported（知らない暗号）・format（PDF でないか、壊れている）
// pdfPages() → JSON [[幅, 高さ], …]（pt）。開いていなければ null
// pdfRender(ページ, 1 pt の画素数, 左, 上, 幅, 高さ) → { data, width, missing, rough }。範囲はページの左上からの画素。描けなければ null
use crate::api::{Static, require};
use crate::pdf_view::{number, open, picture_object};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use i3engine_js::{R, Value, Vm, builtins};
use pdf::{Document, Error, Source};
use web::binding::str_arg;

static OPENED: Static<Option<Document>> = Static(UnsafeCell::new(None));

fn pdf_open(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let path = str_arg(vm, args, 0)?;
    let password = str_arg(vm, args, 1)?;
    *OPENED.get() = None;
    let error = match kingy::read_file(&path, &mut []) {
        None => Error::Unreadable,
        Some(size) => {
            let read = move |at: usize, buf: &mut [u8]| kingy::read_file_at(&path, at, buf);
            match open(&Rc::new(Source::parts(size, Box::new(read))), &password) {
                Ok(doc) => {
                    *OPENED.get() = Some(doc);
                    return Ok(Value::NULL);
                }
                Err(error) => error,
            }
        }
    };
    Ok(vm.new_str(match error {
        Error::Unreadable => "read",
        Error::Password => "password",
        Error::Unknown => "unsupported",
        Error::NotPdf | Error::Broken => "format",
    }))
}

fn pdf_pages(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let Some(doc) = OPENED.get() else { return Ok(Value::NULL) };
    let sizes: Vec<String> = (0..doc.pages()).map(|page| doc.size(page)).map(|(w, h)| format!("[{w},{h}]")).collect();
    Ok(vm.new_str(&format!("[{}]", sizes.join(","))))
}

fn pdf_render(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    let (page, scale) = (number(vm, args, 0)? as usize, number(vm, args, 1)? as f32);
    let mut area = [0; 4];
    for (i, v) in area.iter_mut().enumerate() {
        *v = number(vm, args, 2 + i)? as u32;
    }
    let picture = OPENED.get().as_mut().and_then(|doc| doc.render(page, scale, Some(area)));
    let Some(picture) = picture else { return Ok(Value::NULL) };
    picture_object(vm, &picture)
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "pdfOpen", 2, pdf_open);
    builtins::method(vm, natives, "pdfPages", 0, pdf_pages);
    builtins::method(vm, natives, "pdfRender", 6, pdf_render);
}
