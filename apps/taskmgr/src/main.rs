#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use font::Fonts;
use kingy::ui::{Key, Keyboard};
use kingy::{Language, MouseButton, Permission, PointerKind, Process, Surface, disk_usage, kill, language, memory, processes, read_syscall_log, read_system_log, tr};
use ui::{Align, Button, Canvas, Column, Event, Id, Label, List, Look, Message, Mods, Mouse, Panel, Point, Progress, Rect, Row, Tabs, TextArea, Widget, skin};

kingy::app! {
    type: app,
    permissions: [Read],
    min_size: (SIZE.0, SIZE.1),
    name: { en: "Task Manager", ja: "タスクマネージャー" },
    icon: "assets/icon.png",
    small_icon: "assets/small_icon.png",
}

const PROCESSES: usize = 0;
const SERVICES: usize = 1;
const PERFORMANCE: usize = 2;
const SYSTEM_LOG: usize = 3; // ここから後ろはログ
const SYSTEM_LOG_BYTES: usize = 16 * 1024;
const SYSCALL_LOG_BYTES: usize = 2048 * (256 + 1); // カーネルに残る最大件数と、改行を含めた最大行長
const SIZE: (u16, u16) = (525, 320); // ウィンドウの中身の、起動時と最小の大きさ
const TICK_MS: u64 = 30; // 部品に時刻を伝える間隔
const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * MB;

// プロセスかサービスの一覧
struct Table {
    list: Id,
    end: Id, // 終了ボタン
    ids: Vec<u16>, // 行ごとのタスクの番号
    sort: (usize, bool),
}

// メモリかディスクの使用量
struct Usage {
    title: Id,
    bar: Id,
    used: [Id; 2], // 項目名と値
    free: [Id; 2],
}

struct Log {
    area: Id,
    error: Id,
    refresh: Id,
    buffer: Vec<u8>,
    read: bool,
}

struct App {
    surface: Surface,
    size: (u64, u64),
    fonts: Fonts,
    panel: Panel,
    keyboard: Keyboard,
    tabs: Id,
    tables: [Table; 2],
    usages: [Usage; 2],
    logs: [Log; 2],
    all: Vec<Process>,
    full: bool,              // 次は全部描く
    ticks_per_ms: u64,
}

fn convert(key: Key, shift: bool, ctrl: bool) -> Option<(ui::Key, Mods)> {
    let mods = |shift| Mods { shift, ctrl, alt: false };
    Some(match key {
        Key::Character(c) => (ui::Key::Char(c as char), mods(shift)),
        Key::Enter => (ui::Key::Enter, mods(shift)),
        Key::Backspace => (ui::Key::Backspace, mods(shift)),
        Key::Delete => (ui::Key::Delete, mods(shift)),
        Key::Tab => (ui::Key::Tab, mods(false)),
        Key::BackTab => (ui::Key::Tab, mods(true)),
        Key::Escape => (ui::Key::Escape, mods(shift)),
        Key::Up => (ui::Key::Up, mods(shift)),
        Key::Down => (ui::Key::Down, mods(shift)),
        Key::Left => (ui::Key::Left, mods(shift)),
        Key::Right => (ui::Key::Right, mods(shift)),
        Key::ShiftLeft => (ui::Key::Left, mods(true)),
        Key::ShiftRight => (ui::Key::Right, mods(true)),
        Key::Home => (ui::Key::Home, mods(shift)),
        Key::End => (ui::Key::End, mods(shift)),
        Key::PageUp => (ui::Key::PageUp, mods(shift)),
        Key::PageDown => (ui::Key::PageDown, mods(shift)),
        Key::F1 => (ui::Key::F(1), mods(shift)),
        Key::F2 => (ui::Key::F(2), mods(shift)),
        Key::F3 => (ui::Key::F(3), mods(shift)),
        Key::F4 => (ui::Key::F(4), mods(shift)),
        Key::F5 => (ui::Key::F(5), mods(shift)),
        Key::F6 => (ui::Key::F(6), mods(shift)),
        Key::F7 => (ui::Key::F(7), mods(shift)),
        Key::F8 => (ui::Key::F(8), mods(shift)),
        Key::F9 => (ui::Key::F(9), mods(shift)),
        Key::F10 => (ui::Key::F(10), mods(shift)),
        Key::F11 => (ui::Key::F(11), mods(shift)),
        Key::F12 => (ui::Key::F(12), mods(shift)),
        Key::Click { .. } | Key::Kana(_) | Key::Meta => return None,
    })
}

// 大きさを MB で書く。10 GB 以上は GB（小数1桁）。up なら切り上げる
fn size(bytes: u64, up: bool) -> String {
    let unit = if bytes < 10 * GB { MB } else { GB / 10 };
    let count = if up { bytes.div_ceil(unit) } else { bytes / unit };
    if unit == MB { format!("{count} MB") } else { format!("{}.{} GB", count / 10, count % 10) }
}

// 権限を並べた文
fn permissions(process: &Process) -> String {
    let names = [
        (Permission::Read, tr("Read", "読み")),
        (Permission::Write, tr("Write", "書き")),
        (Permission::External, tr("Network", "通信")),
        (Permission::Settings, tr("Settings", "設定")),
    ];
    let separator = tr(", ", "・");
    let mut text = String::new();
    for (_, name) in names.iter().filter(|(permission, _)| process.has(*permission)) {
        if !text.is_empty() {
            text.push_str(separator);
        }
        text.push_str(name);
    }
    text
}

impl App {
    fn new() -> Option<App> {
        // 枠の分を足して、中身を SIZE にする
        let (width, height) = kingy::screen_size();
        if let Some((outer_width, outer_height)) = kingy::window_size() {
            kingy::resize_window(u64::from(SIZE.0) + outer_width - width, u64::from(SIZE.1) + outer_height - height);
        }
        let surface = kingy::surface()?;
        let mut fonts = Fonts::new();
        let look = loop {
            match Look::new(&mut fonts, surface.scale as i32) {
                Ok(look) => break look,
                Err(missing) => fonts.add(kingy::font(&missing.file())?).ok()?,
            }
        };
        let mut panel = Panel::new(look, skin::FACE);
        let none = Rect::default();
        let titles = [
            tr("Processes", "プロセス"),
            tr("Services", "サービス"),
            tr("Performance", "パフォーマンス"),
            tr("System Log", "システムログ"),
            tr("System Call Log", "システムコールログ"),
        ];
        let tabs = panel.add(none, Tabs::new(&titles));
        let table = |panel: &mut Panel, end: &str| {
            let mut list = List::new(alloc::vec![
                Column::new(tr("Name", "名前"), 0, Align::Left),
                Column::new(tr("Task ID", "タスク番号"), 90, Align::Right),
                Column::new(tr("Heap", "ヒープ"), 85, Align::Right),
                Column::new(tr("Caller", "呼び出し元"), 100, Align::Left),
                Column::new(tr("Permissions", "権限"), 130, Align::Left),
            ]);
            list.multi = false;
            list.sort = Some((0, true));
            let list = panel.add(none, list);
            let mut end = Button::new(end);
            end.disabled = true;
            Table { list, end: panel.add(none, end), ids: Vec::new(), sort: (0, true) }
        };
        let tables = [
            table(&mut panel, tr("End Process", "プロセスを終了")),
            table(&mut panel, tr("End Service", "サービスを終了")),
        ];
        let usage = |panel: &mut Panel, title: &str| Usage {
            title: panel.add(none, Label::new(title)),
            bar: panel.add(none, Progress::new(0, 1)),
            used: [panel.add(none, Label::new(tr("In use", "使用中"))), panel.add(none, Label::new(""))],
            free: [panel.add(none, Label::new(tr("Available", "利用可能"))), panel.add(none, Label::new(""))],
        };
        let usages = [usage(&mut panel, tr("Memory", "メモリ")), usage(&mut panel, tr("Disk", "ディスク"))];
        let log = |panel: &mut Panel| {
            let mut area = TextArea::new("");
            area.read_only = true;
            Log {
                area: panel.add(none, area),
                error: panel.add(none, Label::new(tr("Could not read the log", "ログを取得できませんでした"))),
                refresh: panel.add(none, Button::new(tr("Refresh", "更新"))),
                buffer: Vec::new(),
                read: false,
            }
        };
        let logs = [log(&mut panel), log(&mut panel)];
        let usage_ids = |usage: &Usage| [usage.title, usage.bar, usage.used[0], usage.used[1], usage.free[0], usage.free[1]];
        let performance: Vec<Id> = usages.iter().flat_map(usage_ids).collect();
        let log_ids = |log: &Log| [log.area, log.error, log.refresh];
        panel.pages(
            tabs,
            &[&[tables[0].list, tables[0].end], &[tables[1].list, tables[1].end], &performance, &log_ids(&logs[0]), &log_ids(&logs[1])],
        );
        for log in &logs {
            panel.hide(&fonts, log.error, true);
        }
        panel.focus(&fonts, tabs);
        let mut app = App {
            size: kingy::screen_size(),
            surface,
            fonts,
            panel,
            keyboard: Keyboard::new(),
            tabs,
            tables,
            usages,
            logs,
            all: Vec::new(),
            full: true,
            ticks_per_ms: (kingy::ticks_per_second() / 1000).max(1),
        };
        app.layout();
        app.refresh();
        Some(app)
    }

    fn page(&self) -> usize {
        self.panel.get::<Tabs>(self.tabs).map_or(0, Tabs::selected)
    }

    // ウィンドウの大きさに合わせて並べる
    fn layout(&mut self) {
        let look = self.panel.look;
        let px = |v| look.px(v);
        let margin = px(8);
        let window = Rect::new(0, 0, self.surface.width as i32, self.surface.height as i32);
        let tabs = window.inset(margin);
        self.panel.set_rect(self.tabs, tabs);
        let page = Tabs::page(look, tabs);
        let button = Rect::new(page.right() - px(100), page.bottom() - px(22), px(100), px(22));
        let above = Rect { h: (button.y - px(8) - page.y).max(0), ..page };
        for table in &self.tables {
            self.panel.set_rect(table.list, above);
            self.panel.set_rect(table.end, button);
        }
        let mut y = page.y;
        for usage in &self.usages {
            let row = |y| Rect::new(page.x, y, page.w, px(20));
            let label = px(110).min(page.w);
            let pair = |y| (Rect { w: label, ..row(y) }, Rect { x: page.x + label, w: page.w - label, ..row(y) });
            self.panel.set_rect(usage.title, row(y));
            self.panel.set_rect(usage.bar, Rect::new(page.x, y + px(22), page.w, px(16)));
            for (ids, y) in [(usage.used, y + px(46)), (usage.free, y + px(66))] {
                let (name, value) = pair(y);
                self.panel.set_rect(ids[0], name);
                self.panel.set_rect(ids[1], value);
            }
            y += px(106);
        }
        let button = Rect { x: page.right() - px(75), w: px(75), ..button };
        for log in &self.logs {
            self.panel.set_rect(log.area, above);
            self.panel.set_rect(log.error, Rect { h: px(20), ..above });
            self.panel.set_rect(log.refresh, button);
        }
        self.full = true;
    }

    fn resize(&mut self) {
        let size = kingy::screen_size();
        if size == self.size {
            return;
        }
        let Some(surface) = kingy::surface() else { return };
        (self.size, self.surface) = (size, surface);
        self.layout();
    }

    fn set_label(&mut self, id: Id, text: &str) {
        if self.panel.get::<Label>(id).is_some_and(|label| label.text != text) {
            self.panel.get_mut::<Label>(id).unwrap().text = text.into();
        }
    }

    // 1秒ごとに、今のページの中身を読み直す
    fn refresh(&mut self) {
        let mut buf = alloc::vec![Process::EMPTY; 16];
        while processes(&mut buf).len() == buf.len() {
            buf.resize(buf.len() * 2, Process::EMPTY); // 入りきらなかったかもしれない
        }
        self.all = processes(&mut buf).to_vec();
        for index in [PROCESSES, SERVICES] {
            self.fill_table(index);
        }
        self.show_usage(0, Some(memory()));
        if self.page() == PERFORMANCE {
            self.show_usage(1, disk_usage()); // 初回は空きを数えるのに時間がかかるので、ページを開いてから読む
        }
    }

    fn name_of(&self, id: u16) -> &str {
        if id == 0 {
            return tr("Home", "ホーム");
        }
        self.all.iter().find(|p| p.id == id).map_or("?", |p| p.name())
    }

    // 一覧を読み直す。選んでいる行は、同じタスクを指し続ける
    fn fill_table(&mut self, index: usize) {
        let (column, ascending) = self.tables[index].sort;
        let mut items: Vec<&Process> = self.all.iter().filter(|p| p.service == (index == SERVICES)).collect();
        let caller = |p: &Process| p.caller.map_or("", |id| self.name_of(id));
        items.sort_by(|a, b| {
            let order = match column {
                1 => a.id.cmp(&b.id),
                2 => a.heap_kb.cmp(&b.heap_kb),
                3 => caller(a).cmp(caller(b)),
                4 => permissions(a).cmp(&permissions(b)),
                _ => a.name().cmp(b.name()),
            };
            if ascending { order } else { order.reverse() }
        });
        let rows: Vec<Row> = items
            .iter()
            .map(|p| Row::new(&[p.name(), &format!("{}", p.id), &format!("{} KB", p.heap_kb), caller(p), &permissions(p)]))
            .collect();
        let ids: Vec<u16> = items.iter().map(|p| p.id).collect();
        let table = &self.tables[index];
        let Some(list) = self.panel.get::<List>(table.list) else { return };
        let same = list.rows.len() == rows.len() && list.rows.iter().zip(&rows).all(|(a, b)| a.cells == b.cells);
        if same && list.sort == Some(table.sort) {
            return self.enable_end(index);
        }
        let chosen = list.selected().next().and_then(|row| table.ids.get(row).copied());
        let sort = table.sort;
        let list = self.panel.get_mut::<List>(table.list).unwrap();
        list.rows = rows;
        list.sort = Some(sort);
        list.select_only(chosen.and_then(|id| ids.iter().position(|&i| i == id)));
        self.tables[index].ids = ids;
        self.enable_end(index);
    }

    fn chosen(&self, index: usize) -> Option<u16> {
        let table = &self.tables[index];
        let row = self.panel.get::<List>(table.list)?.selected().next()?;
        table.ids.get(row).copied()
    }

    // 行を選んでいるときだけ、終了ボタンを押せる
    fn enable_end(&mut self, index: usize) {
        let disabled = self.chosen(index).is_none();
        let end = self.tables[index].end;
        if self.panel.get::<Button>(end).is_some_and(|button| button.disabled != disabled) {
            self.panel.get_mut::<Button>(end).unwrap().disabled = disabled;
        }
    }

    fn show_usage(&mut self, index: usize, usage: Option<(u64, u64)>) {
        let ids = (self.usages[index].bar, self.usages[index].used[1], self.usages[index].free[1]);
        let (value, max, used, free) = match usage {
            Some((used, total)) => {
                let percent = if total == 0 { 0 } else { used * 100 / total };
                let used_size = size(used, true);
                let used_text = match language() {
                    Language::English => format!("{used_size} ({percent}%)"),
                    Language::Japanese => format!("{used_size}（{percent}%）"),
                };
                ((used / MB) as i32, (total / MB).max(1) as i32, used_text, size(total - used, false))
            }
            None => (0, 1, tr("Unavailable", "取得できません").into(), String::new()),
        };
        if self.panel.get::<Progress>(ids.0).is_some_and(|bar| (bar.value, bar.max) != (value, max)) {
            *self.panel.get_mut::<Progress>(ids.0).unwrap() = Progress::new(value, max);
        }
        self.set_label(ids.1, &used);
        self.set_label(ids.2, &free);
    }

    // ログを読み直して、末尾を見せる
    fn read_log(&mut self, index: usize) {
        let log = &mut self.logs[index];
        log.read = true;
        let capacity = if index == 0 { SYSTEM_LOG_BYTES } else { SYSCALL_LOG_BYTES };
        if log.buffer.is_empty() && log.buffer.try_reserve_exact(capacity).is_ok() {
            log.buffer.resize(capacity, 0);
        }
        let read = if log.buffer.is_empty() {
            None
        } else if index == 0 {
            read_system_log(&mut log.buffer)
        } else {
            read_syscall_log(&mut log.buffer)
        };
        let (area, error) = (log.area, log.error);
        self.panel.hide(&self.fonts, error, read.is_some());
        self.panel.hide(&self.fonts, area, read.is_none());
        let Some(len) = read else { return };
        let bytes = &self.logs[index].buffer[..len];
        let text = String::from_utf8_lossy(bytes.strip_suffix(b"\n").unwrap_or(bytes));
        let look = self.panel.look;
        let rect = self.panel.rect(area);
        let widget = self.panel.get_mut::<TextArea>(area).unwrap();
        widget.set_text(&text);
        widget.event(&self.fonts, look, rect, Event::Key(ui::Key::End, Mods { ctrl: true, ..Mods::default() }));
    }

    // タブを開いたとき
    fn opened(&mut self) {
        match self.page() {
            PERFORMANCE => self.refresh(),
            page if page >= SYSTEM_LOG && !self.logs[page - SYSTEM_LOG].read => self.read_log(page - SYSTEM_LOG),
            _ => {}
        }
    }

    fn handle(&mut self, result: Option<(Id, Message)>) {
        let Some((id, message)) = result else { return };
        match message {
            Message::Change if id == self.tabs => self.opened(),
            Message::Click => {
                if let Some(index) = self.logs.iter().position(|log| log.refresh == id) {
                    self.read_log(index);
                }
                if let Some(index) = self.tables.iter().position(|table| table.end == id) {
                    if let Some(task) = self.chosen(index) {
                        kill(task);
                        self.refresh();
                    }
                }
            }
            Message::Select => {
                if let Some(index) = self.tables.iter().position(|table| table.list == id) {
                    self.enable_end(index);
                }
            }
            Message::Sort(column) => {
                if let Some(index) = self.tables.iter().position(|table| table.list == id) {
                    let sort = &mut self.tables[index].sort;
                    *sort = (column, sort.0 != column || !sort.1);
                    self.fill_table(index);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, key: Key) {
        let (shift, ctrl) = (self.keyboard.shift_pressed(), self.keyboard.ctrl_pressed());
        // Ctrl+Tab で次のタブ、Ctrl+Shift+Tab で前のタブ
        if ctrl && matches!(key, Key::Tab | Key::BackTab) {
            let count = 5;
            let next = (self.page() + if key == Key::Tab { 1 } else { count - 1 }) % count;
            self.panel.get_mut::<Tabs>(self.tabs).unwrap().select(next);
            self.opened();
            return;
        }
        if key == Key::F5 {
            match self.page() {
                page if page >= SYSTEM_LOG => self.read_log(page - SYSTEM_LOG),
                _ => self.refresh(),
            }
            return;
        }
        if let Some((key, mods)) = convert(key, shift, ctrl) {
            let result = self.panel.event(&self.fonts, Event::Key(key, mods));
            self.handle(result);
        }
    }

    fn input(&mut self) {
        while let Some(code) = kingy::get_key_code() {
            if let Some(key) = self.keyboard.process(code) {
                self.key(key);
            }
        }
        while let Some(pointer) = kingy::poll_pointer() {
            let px = |v: i64| (v * self.surface.scale as i64 / 100) as i32;
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            let mouse = |button| if button == MouseButton::Right { Mouse::Right } else { Mouse::Left };
            let mods = Mods { shift: self.keyboard.shift_pressed(), ctrl: self.keyboard.ctrl_pressed(), alt: false };
            let event = match pointer.kind {
                PointerKind::Move => Event::Move(at),
                PointerKind::Down(button) => Event::Down(at, mouse(button), mods),
                PointerKind::Up(button) => Event::Up(at, mouse(button)),
                PointerKind::Wheel(notches) => Event::Wheel(at, i32::from(notches)),
                PointerKind::Leave => Event::Leave,
            };
            let result = self.panel.event(&self.fonts, event);
            self.handle(result);
        }
        self.panel.set_appearance(kingy::appearance());
        let result = self.panel.event(&self.fonts, Event::Tick((kingy::ticks() / self.ticks_per_ms) as u32));
        self.handle(result);
    }

    fn paint(&mut self) {
        let (width, height, stride) = (self.surface.width, self.surface.height, self.surface.stride);
        let all = core::mem::take(&mut self.full);
        let pixels = self.surface.pixels();
        if all {
            for row in pixels.chunks_mut(stride).take(height) {
                row[..width].fill(skin::FACE);
            }
        }
        let mut canvas = Canvas::with_stride(pixels, width, height, stride, &mut self.fonts, self.panel.look);
        let bounds = canvas.bounds();
        let rect = if all { bounds } else { self.panel.paint(&mut canvas, false).intersect(bounds) };
        if all {
            self.panel.paint(&mut canvas, true);
        }
        if rect.w > 0 && rect.h > 0 {
            self.surface.present(rect.x as usize, rect.y as usize, rect.w as usize, rect.h as usize);
        }
    }
}

#[unsafe(no_mangle)]
fn main() {
    let Some(mut app) = App::new() else { kingy::exit(1) };
    let mut second = kingy::time();
    loop {
        app.resize();
        app.input();
        let now = kingy::time();
        if core::mem::replace(&mut second, now) != now {
            app.refresh();
        }
        app.paint();
        kingy::wait(TICK_MS);
    }
}
