//! ファイルの中身。大きなファイルは、要る所だけを読む
use crate::object::Lexer;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// 場所を渡すと、そこから読んで、読めた長さを返す
pub type ReadAt = dyn Fn(usize, &mut [u8]) -> Option<usize>;

const BLOCK: usize = 16 << 10;
const KEPT: usize = 128; // 覚えておくブロックの数
const MAX_WINDOW: usize = 64 << 20; // 1 つの値の大きさの上限

enum Data {
    Whole(Vec<u8>),
    Parts { read: Box<ReadAt>, blocks: RefCell<Vec<(usize, Rc<Vec<u8>>)>> }, // 後ろほど、最近使ったもの
}

pub struct Source {
    data: Data,
    size: usize,
    failed: Cell<bool>,
}

impl Source {
    pub fn whole(data: Vec<u8>) -> Source {
        Source { size: data.len(), data: Data::Whole(data), failed: Cell::new(false) }
    }

    pub fn parts(size: usize, read: Box<ReadAt>) -> Source {
        Source { size, data: Data::Parts { read, blocks: RefCell::default() }, failed: Cell::new(false) }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// USB メモリが抜かれたなどで、読めない所があった
    pub fn failed(&self) -> bool {
        self.failed.get()
    }

    pub(crate) fn retry(&self) {
        self.failed.set(false);
    }

    fn fill(&self, read: &ReadAt, at: usize, out: &mut [u8]) -> usize {
        let whole = out.len().min(self.size.saturating_sub(at));
        let mut done = 0;
        while done < whole {
            match read(at + done, &mut out[done..whole]) {
                Some(n) if n > 0 => done += n,
                _ => {
                    self.failed.set(true);
                    break;
                }
            }
        }
        done
    }

    fn block(&self, read: &ReadAt, blocks: &RefCell<Vec<(usize, Rc<Vec<u8>>)>>, index: usize) -> Rc<Vec<u8>> {
        let mut blocks = blocks.borrow_mut();
        let found = blocks.iter().rposition(|b| b.0 == index).map(|i| blocks.remove(i).1);
        let block = found.unwrap_or_else(|| {
            let mut data = vec![0; BLOCK];
            let n = self.fill(read, index * BLOCK, &mut data);
            data.truncate(n);
            Rc::new(data)
        });
        if self.failed() {
            return block;
        }
        if blocks.len() >= KEPT {
            blocks.remove(0);
        }
        blocks.push((index, block.clone()));
        block
    }

    /// at からの length byte（ファイルの終わりまで）
    pub fn get(&self, at: usize, length: usize) -> Cow<'_, [u8]> {
        let at = at.min(self.size);
        let length = length.min(self.size - at);
        match &self.data {
            Data::Whole(data) => Cow::Borrowed(&data[at..at + length]),
            Data::Parts { read, .. } if length > BLOCK * 2 => {
                let mut out = vec![0; length];
                let n = self.fill(read, at, &mut out);
                out.truncate(n);
                Cow::Owned(out)
            }
            Data::Parts { read, blocks } => {
                let mut out = Vec::with_capacity(length);
                while out.len() < length {
                    let from = at + out.len();
                    let block = self.block(read, blocks, from / BLOCK);
                    let Some(rest) = block.get(from % BLOCK..).filter(|rest| !rest.is_empty()) else { break };
                    out.extend_from_slice(&rest[..rest.len().min(length - out.len())]);
                }
                Cow::Owned(out)
            }
        }
    }

    /// at から値を読む。f が返したものと、読み終えた場所
    pub fn parse<T>(&self, at: usize, f: impl Fn(&mut Lexer) -> Option<T>) -> Option<(T, usize)> {
        if let Data::Whole(data) = &self.data {
            let mut lexer = Lexer::new(data, at);
            return f(&mut lexer).map(|v| (v, lexer.pos));
        }
        let mut length = 1 << 10;
        loop {
            let data = self.get(at, length);
            let mut lexer = Lexer::new(&data, 0);
            let found = f(&mut lexer);
            // 読んだ分の終わりに近ければ、途中で切れたかもしれない
            if data.len() < length || lexer.pos + 256 < data.len() || length >= MAX_WINDOW {
                return found.map(|v| (v, at + lexer.pos));
            }
            length = (length * 8).min(MAX_WINDOW);
        }
    }

    /// from より後ろで、最初に what のある所
    pub fn find(&self, what: &[u8], from: usize) -> Option<usize> {
        let first = *what.first()?;
        let mut from = from;
        loop {
            let part = self.get(from, if matches!(self.data, Data::Whole(_)) { usize::MAX } else { BLOCK });
            let mut at = 0;
            while let Some(next) = part[at..].iter().position(|&b| b == first) {
                at += next;
                if part[at..].starts_with(what) {
                    return Some(from + at);
                }
                at += 1;
            }
            // 境目をまたぐものを見落とさないように、少し重ねる
            if from + part.len() >= self.size || part.len() < what.len() {
                return None;
            }
            from += part.len() + 1 - what.len();
        }
    }
}
