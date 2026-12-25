// ページの字の選択: 画面の位置から文書の位置を引く、選んだ範囲から塗る字と写す文字列を出す
use alloc::string::String;
use alloc::vec::Vec;
use engine::css::{Display, Styles, UserSelect, WhiteSpaceCollapse};
use engine::{Document, NodeId, NodeKind};
use layout::{DisplayList, Item, Measure, Source};
use web::host::Point;

const MAX_WALK: usize = 1 << 21; // 選んだ範囲をたどるノードの上限

// 画面の位置に近い、文書の字の境目
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Caret {
    pub out: u32,     // DisplayList::text の byte
    pub point: Point, // 文書の位置
    pub after: bool,  // ポインタが境目の前の字の上にある（後ろの字ではなく）
}

fn element_of(doc: &Document, node: NodeId) -> Option<NodeId> {
    if doc.kind(node) == NodeKind::Element { Some(node) } else { doc.parent(node) }
}

// node（またはその親の要素）の user-select の使われる値が none でないか
pub fn selectable(doc: &Document, styles: &Styles, node: NodeId) -> bool {
    let mut at = element_of(doc, node);
    while let Some(n) = at {
        match styles.get(n).map(|s| s.boxs.user_select) {
            Some(UserSelect::None) => return false,
            Some(UserSelect::Text | UserSelect::All | UserSelect::Contain) => return true,
            _ => {}
        }
        at = doc.parent(n);
    }
    true
}

// user-select: all でまとめて選ぶ要素（いちばん外側のもの）
pub fn all_root(doc: &Document, styles: &Styles, node: NodeId) -> Option<NodeId> {
    let mut at = element_of(doc, node);
    let mut found = None;
    while let Some(n) = at {
        match styles.get(n).map(|s| s.boxs.user_select) {
            Some(UserSelect::All) => found = Some(n),
            Some(UserSelect::Auto) | None => {}
            _ => break,
        }
        at = doc.parent(n);
    }
    found
}

// out の位置の字を含む Source の番号
fn source_at(sources: &[Source], out: u32) -> Option<usize> {
    let at = sources.partition_point(|s| s.out <= out).checked_sub(1)?;
    (out < sources[at].out + sources[at].len).then_some(at)
}

// start から len byte に掛かる Source の範囲
fn sources_in(sources: &[Source], start: u32, len: u32) -> core::ops::Range<usize> {
    let end = start.saturating_add(len);
    let from = sources.partition_point(|s| s.out + s.len <= start);
    from..from + sources[from..].partition_point(|s| s.out < end)
}

// Source の中の byte の位置を、文書の位置にする
fn point_in(list: &DisplayList, s: &Source, out: u32) -> Point {
    let text = list.text.get(s.out as usize..out as usize).unwrap_or("");
    let n16: u32 = text.chars().map(|c| c.len_utf16() as u32).sum();
    (NodeId::from_index(s.node as usize), s.src + n16)
}

// ページの (x, y)（画素）に近い、選べる字の境目
pub fn caret_at(list: &DisplayList, m: &mut dyn Measure, doc: &Document, styles: &Styles, x: i32, y: i32) -> Option<Caret> {
    // 文書の字の行と、その縦の近さ
    let rows: Vec<(i32, usize)> = list
        .entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let Item::Text { start, len, .. } = e.item else { return None };
            if sources_in(&list.sources, start, len).is_empty() {
                return None; // 文書の字ではない（::before など）
            }
            Some((if y < e.top { e.top - y } else if y >= e.bottom { y - e.bottom + 1 } else { 0 }, i))
        })
        .collect();
    let ok = |s: &Source| doc.is_alive(NodeId::from_index(s.node as usize)) && doc.kind(NodeId::from_index(s.node as usize)) == NodeKind::Text && selectable(doc, styles, NodeId::from_index(s.node as usize));
    // 縦に近い行から順に、選べる字のうち横にいちばん近いもの
    let mut floor = -1;
    loop {
        let dy = rows.iter().map(|r| r.0).filter(|&d| d > floor).min()?;
        let mut best: Option<(i32, usize)> = None;
        for &(_, at) in rows.iter().filter(|r| r.0 == dy) {
            let Item::Text { x: x0, font, start, len, .. } = list.entries[at].item else { continue };
            if !list.sources[sources_in(&list.sources, start, len)].iter().any(ok) {
                continue;
            }
            let text = list.text.get(start as usize..(start + len) as usize).unwrap_or("");
            let x1 = x0 + (m.width(font, text) >> 6);
            let dx = if x < x0 { x0 - x } else if x > x1 { x - x1 } else { 0 };
            if best.is_none_or(|b| dx < b.0) {
                best = Some((dx, at));
            }
        }
        if let Some((_, at)) = best {
            return caret_in(list, m, doc, styles, at, x);
        }
        floor = dy;
    }
}

// entries[at] の字のうち、横の位置 x に近い境目
fn caret_in(list: &DisplayList, m: &mut dyn Measure, doc: &Document, styles: &Styles, at: usize, x: i32) -> Option<Caret> {
    let Item::Text { x: x0, font, start, len, .. } = list.entries[at].item else { return None };
    let text = list.text.get(start as usize..(start + len) as usize)?;
    let target = i64::from(x) * 64;
    let stops = m.stops(font, text);
    let mut pen = i64::from(x0) * 64;
    // ポインタの下の字の、近いほうの端（右に外れたら最後の字の後ろ）
    let (mut off, mut after) = (text.len(), true);
    for ((i, c), stop) in text.char_indices().zip(stops) {
        let adv = i64::from(x0) * 64 + i64::from(stop) - pen;
        if target < pen + adv {
            (off, after) = if target < pen + adv / 2 { (i, false) } else { (i + c.len_utf8(), true) };
            break;
        }
        pen += adv;
    }
    let out = start + off as u32;
    // 選べる Source の中に収める
    let range = sources_in(&list.sources, start, len);
    let ok = |s: &&Source| doc.kind(NodeId::from_index(s.node as usize)) == NodeKind::Text && selectable(doc, styles, NodeId::from_index(s.node as usize));
    let s = match source_at(&list.sources, out).filter(|&i| range.contains(&i)).map(|i| &list.sources[i]).filter(ok) {
        Some(s) => s,
        None => {
            // 境目が Source の終わり、または文書の字でない所: いちばん近い Source の端へ
            let dist = |s: &&Source| if out < s.out { s.out - out } else { out.saturating_sub(s.out + s.len) };
            list.sources[range].iter().filter(ok).min_by_key(dist)?
        }
    };
    let out = out.clamp(s.out, s.out + s.len);
    Some(Caret { out, point: point_in(list, s, out), after })
}

// start から end まで（文書の順）にある字のノードと、その中の範囲（UTF-16）。ノードの番号の順
fn texts_between(doc: &Document, start: Point, end: Point) -> Vec<(u32, u32, u32)> {
    let chars = |n: NodeId| matches!(doc.kind(n), NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction);
    let next = |n: NodeId, into: bool| -> Option<NodeId> {
        if into {
            if let Some(c) = doc.first_child(n) {
                return Some(c);
            }
        }
        let mut at = n;
        loop {
            if let Some(s) = doc.next_sibling(at) {
                return Some(s);
            }
            at = doc.parent(at)?;
        }
    };
    let child = |n: NodeId, i: u32| doc.children(n).nth(i as usize);
    let (sn, so) = start;
    let (en, eo) = end;
    let first = if chars(sn) { Some(sn) } else { child(sn, so).or_else(|| next(sn, false)) };
    // 文字のノードでない終わりは、そこから先を含まない
    let stop = if chars(en) { None } else { child(en, eo).or_else(|| next(en, false)) };
    let mut out = Vec::new();
    let mut at = first;
    let mut steps = 0;
    while let Some(n) = at {
        if Some(n) == stop || steps > MAX_WALK {
            break;
        }
        steps += 1;
        if doc.kind(n) == NodeKind::Text {
            let lo = if n == sn { so } else { 0 };
            let hi = if n == en { eo } else { u32::MAX };
            out.push((n.index() as u32, lo, hi));
        }
        if n == en {
            break;
        }
        at = next(n, true);
    }
    out.sort_unstable();
    out
}

// 文書の start から end までのうち、描いてある字（DisplayList::text の byte の範囲。順に並び、重ならない）
pub fn ranges(list: &DisplayList, doc: &Document, styles: &Styles, start: Point, end: Point) -> Vec<(u32, u32)> {
    if !doc.is_alive(start.0) || !doc.is_alive(end.0) {
        return Vec::new();
    }
    let nodes = texts_between(doc, start, end);
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut last: Option<(u32, bool)> = None; // 直前に調べたノードと、選べるか
    for s in &list.sources {
        let Ok(at) = nodes.binary_search_by_key(&s.node, |n| n.0) else { continue };
        let ok = match last {
            Some((node, ok)) if node == s.node => ok,
            _ => {
                let ok = selectable(doc, styles, NodeId::from_index(s.node as usize));
                last = Some((s.node, ok));
                ok
            }
        };
        if !ok {
            continue;
        }
        let (_, lo, hi) = nodes[at];
        let text = list.text.get(s.out as usize..(s.out + s.len) as usize).unwrap_or("");
        let mut pos = s.src;
        for (i, c) in text.char_indices() {
            if pos >= lo && pos < hi {
                let (a, b) = (s.out + i as u32, s.out + (i + c.len_utf8()) as u32);
                match out.last_mut() {
                    Some(r) if r.1 == a => r.1 = b,
                    _ => out.push((a, b)),
                }
            }
            pos += c.len_utf16() as u32;
            if pos >= hi {
                break;
            }
        }
    }
    out
}

// 入力欄 node の値の lo から hi（UTF-16）のうち、描いてある字
pub fn field_ranges(list: &DisplayList, node: NodeId, lo: u32, hi: u32) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for s in list.sources.iter().filter(|s| s.node as usize == node.index()) {
        let mut pos = s.src;
        for (i, c) in list.text.get(s.out as usize..(s.out + s.len) as usize).unwrap_or("").char_indices() {
            if pos >= lo && pos < hi {
                let (a, b) = (s.out + i as u32, s.out + (i + c.len_utf8()) as u32);
                match out.last_mut() {
                    Some(r) if r.1 == a => r.1 = b,
                    _ => out.push((a, b)),
                }
            }
            pos += c.len_utf16() as u32;
        }
    }
    out
}

// 選んだ字の文字列。ブロックの境目・<br>・残す改行の所は改行、表のセルの間はタブにする
pub fn text_of(list: &DisplayList, doc: &Document, styles: &Styles, ranges: &[(u32, u32)]) -> String {
    let mut out = String::new();
    let mut prev: Option<(u32, u32)> = None; // 直前の字のノードと、その終わり（UTF-16）
    for &(a, b) in ranges {
        for s in &list.sources[sources_in(&list.sources, a, b - a)] {
            let (ca, cb) = (a.max(s.out), b.min(s.out + s.len));
            if ca >= cb || !doc.is_alive(NodeId::from_index(s.node as usize)) {
                continue;
            }
            let (from, to) = (point_in(list, s, ca).1, point_in(list, s, cb).1);
            match prev {
                Some((node, end)) if node == s.node => {
                    if from > end && kept_newline(doc, styles, NodeId::from_index(node as usize), end, from) {
                        out.push('\n');
                    }
                }
                Some((node, _)) => match gap(doc, styles, NodeId::from_index(node as usize), NodeId::from_index(s.node as usize)) {
                    Gap::Line => out.push('\n'),
                    Gap::Cell => out.push('\t'),
                    Gap::None => {}
                },
                None => {}
            }
            out.push_str(list.text.get(ca as usize..cb as usize).unwrap_or(""));
            prev = Some((s.node, to));
        }
    }
    out
}

// 文字のノードの from から to（UTF-16）の間に、white-space で残す改行があるか
fn kept_newline(doc: &Document, styles: &Styles, node: NodeId, from: u32, to: u32) -> bool {
    let keeps = doc.parent(node).and_then(|p| styles.get(p)).is_some_and(|s| {
        matches!(s.text.white_space_collapse, WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::PreserveBreaks | WhiteSpaceCollapse::BreakSpaces)
    });
    let mut pos = 0;
    keeps
        && doc.text(node).chars().any(|c| {
            let at = pos;
            pos += c.len_utf16() as u32;
            at >= from && at < to && c == '\n'
        })
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    None,
    Cell,
    Line,
}

// 文書の順で a の後ろから b の前までにある区切り（出入りする要素と、間の要素）
fn gap(doc: &Document, styles: &Styles, a: NodeId, b: NodeId) -> Gap {
    let of = |n: NodeId| -> Gap {
        if doc.kind(n) != NodeKind::Element {
            return Gap::None;
        }
        if doc.is_html(n, engine::names::BR) {
            return Gap::Line;
        }
        match styles.get(n).map(|s| s.boxs.display) {
            Some(display) if display.is_inline() => Gap::None,
            None | Some(Display::None | Display::Contents | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable) => Gap::None,
            Some(Display::TableCell) => Gap::Cell,
            _ => Gap::Line,
        }
    };
    // a から出ていく要素（b の祖先は除く）
    let mut most = Gap::None;
    let mut up = doc.parent(a);
    while let Some(n) = up {
        let mut inside = doc.parent(b);
        while let Some(m) = inside {
            if m == n {
                break;
            }
            inside = doc.parent(m);
        }
        if inside.is_some() {
            break;
        }
        most = most.max(of(n));
        up = doc.parent(n);
    }
    // 間に出てくる要素（b の祖先も通る）
    let mut at = a;
    for _ in 0..4096 {
        let next = match doc.first_child(at).filter(|_| at != a) {
            Some(c) => Some(c),
            None => {
                let mut n = at;
                loop {
                    if let Some(s) = doc.next_sibling(n) {
                        break Some(s);
                    }
                    match doc.parent(n) {
                        Some(p) => n = p,
                        None => break None,
                    }
                }
            }
        };
        let Some(n) = next.filter(|&n| n != b) else { return most };
        most = most.max(of(n));
        if most == Gap::Line {
            return most;
        }
        at = n;
    }
    Gap::Line
}

// 単語を選ぶときの、字の種類
fn class(c: char) -> u8 {
    match c {
        c if c.is_whitespace() => 0,
        c if c.is_alphanumeric() && (c as u32) < 0x2E80 || c == '_' => 1,
        '\u{3040}'..='\u{309F}' => 2,                           // ひらがな
        '\u{30A0}'..='\u{30FF}' | '\u{FF66}'..='\u{FF9F}' => 3, // カタカナ（ー を含む）
        '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}' | '々' => 4,
        c if c.is_alphanumeric() => 5,
        _ => 6,
    }
}

// 文字のノードの at（UTF-16）の字を含む単語。after なら at の前の字
pub fn word(doc: &Document, (node, at): Point, after: bool) -> (Point, Point) {
    if doc.kind(node) != NodeKind::Text {
        return ((node, at), (node, at));
    }
    let chars: Vec<(u32, char)> = {
        let mut pos = 0;
        doc.text(node)
            .chars()
            .map(|c| {
                let p = pos;
                pos += c.len_utf16() as u32;
                (p, c)
            })
            .collect()
    };
    let end16 = |i: usize| chars.get(i).map_or_else(|| chars.last().map_or(0, |&(p, c)| p + c.len_utf16() as u32), |&(p, _)| p);
    let Some(mut i) = chars.iter().position(|&(p, _)| p >= at).or(Some(chars.len())) else { return ((node, at), (node, at)) };
    if (after || i == chars.len()) && i > 0 {
        i -= 1;
    }
    let Some(&(_, c)) = chars.get(i) else { return ((node, at), (node, at)) };
    let k = class(c);
    let (mut a, mut b) = (i, i + 1);
    if k != 6 {
        while a > 0 && class(chars[a - 1].1) == k {
            a -= 1;
        }
        while b < chars.len() && class(chars[b].1) == k {
            b += 1;
        }
    }
    ((node, end16(a)), (node, end16(b)))
}

// node を含む段落（いちばん近いブロックの箱）の中身
pub fn paragraph(doc: &Document, styles: &Styles, node: NodeId) -> (Point, Point) {
    let mut at = element_of(doc, node);
    while let Some(n) = at {
        let display = styles.get(n).map(|s| s.boxs.display);
        if display.is_some_and(|display| !display.is_inline() && display != Display::Contents) || doc.parent(n).is_none() {
            return ((n, 0), (n, doc.children(n).count() as u32));
        }
        at = doc.parent(n);
    }
    ((node, 0), (node, 0))
}

// 描いてある字から query を全部探す（大文字と小文字、続く空白の違いは見ない）。文書の順
pub fn find(list: &DisplayList, doc: &Document, styles: &Styles, query: &str) -> Vec<(Point, Point)> {
    let fold = |c: char| if c.is_whitespace() { ' ' } else { c.to_lowercase().next().unwrap_or(c) };
    let mut want: Vec<char> = Vec::new();
    for c in query.chars().map(fold) {
        if !(c == ' ' && want.last() == Some(&' ')) {
            want.push(c);
        }
    }
    let mut drawn: Vec<u32> = list.sources.iter().map(|s| s.node).collect();
    drawn.sort_unstable();
    drawn.dedup();
    // ページの字と、その文書の位置
    let mut page: Vec<(char, Point)> = Vec::new();
    let mut last: Option<NodeId> = None;
    for node in doc.flat_descendants(doc.root()) {
        if doc.kind(node) != NodeKind::Text || drawn.binary_search(&(node.index() as u32)).is_err() {
            continue;
        }
        if last.is_some_and(|last| gap(doc, styles, last, node) != Gap::None) {
            page.push(('\n', (node, 0)));
        }
        last = Some(node);
        let mut at = 0;
        for c in doc.text(node).chars() {
            let folded = fold(c);
            if !(folded == ' ' && page.last().is_some_and(|p| p.0 == ' ')) {
                page.push((folded, (node, at)));
            }
            at += c.len_utf16() as u32;
        }
    }
    let mut out = Vec::new();
    let mut at = 0;
    while !want.is_empty() && at + want.len() <= page.len() {
        if page[at..at + want.len()].iter().zip(&want).all(|(p, w)| p.0 == *w) {
            let (node, end) = page[at + want.len() - 1].1;
            let width = doc.text(node).encode_utf16().nth(end as usize).map_or(1, |u| if (0xD800..0xDC00).contains(&u) { 2 } else { 1 });
            out.push((page[at].1, (node, end + width)));
            at += want.len();
        } else {
            at += 1;
        }
    }
    out
}
