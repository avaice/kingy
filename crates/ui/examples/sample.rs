// 部品の見本を PNG に描く
//   cargo run --example sample -- <出力フォルダ>

use font::Fonts;
use ui::{
    Align, Button, Canvas, Checkbox, Choice, Column, Dialog, Edit, Event, Icon, Id, Item, Key, Label, List, Look,
    MenuBar, Message, Mods, Mouse, Node, Panel, Point, Progress, Radio, Rect, Row, Select, Slider, StatusBar, Tabs,
    TextArea, TextField, ToolButton, Tree, Widget, skin,
};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/fonts");
const ICONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons");

fn icon(name: &str) -> Icon {
    let image = image::decode(&std::fs::read(format!("{ICONS}/{name}-16.png")).unwrap(), None).unwrap();
    Icon { width: image.width as usize, height: image.height as usize, pixels: image.pixels }
}

// Explorer の一覧。focus なら Tab でフォーカスを入れ、Shift+↓ で2行選ぶ
fn files(fonts: &Fonts, look: Look, rect: Rect, focus: bool) -> (Panel, Id) {
    let mut list = List::new(vec![
        Column::new("名前", 0, Align::Left),
        Column::new("サイズ", 64, Align::Right),
        Column::new("更新日時", 112, Align::Left),
    ]);
    list.icons = vec![icon("folder"), icon("text-file"), icon("file")];
    list.sort = Some((0, true));
    let rows = [
        ("写真", "", 0),
        ("書類", "", 0),
        ("メモ.txt", "1 KB", 1),
        ("下書き.txt", "3 KB", 1),
        ("kernel.bin", "236 KB", 2),
        ("font16.bin", "512 KB", 2),
        ("readme.txt", "2 KB", 1),
        ("wallpaper.bmp", "900 KB", 2),
    ];
    list.rows = rows
        .map(|(name, size, icon)| Row {
            icon: Some(icon),
            dim: name == "下書き.txt",
            ..Row::new(&[name, size, "2026/12/11 09:30"])
        })
        .into();
    let mut panel = Panel::new(look, skin::FACE);
    let id = panel.add(rect, list);
    panel.event(
        fonts,
        Event::Down(Point { x: rect.x + 40, y: rect.y + look.px(21 + 50) }, Mouse::Left, Mods::default()),
    );
    panel.event(fonts, Event::Up(Point { x: rect.x + 40, y: rect.y + look.px(21 + 50) }, Mouse::Left));
    if focus {
        panel.event(fonts, Event::Key(Key::Down, Mods { shift: true, ..Mods::default() }));
        panel.event(fonts, Event::Move(Point { x: rect.x + 40, y: rect.y + look.px(21 + 10) }));
    } else {
        // フォーカスがなければ選択は灰色。ポインターはスクロールバーのつまみの上
        panel.event(fonts, Event::Blur);
        panel.event(fonts, Event::Move(Point { x: rect.right() - 4, y: rect.y + look.px(40) }));
    }
    (panel, id)
}

fn look(fonts: &mut Fonts, scale: i32) -> Look {
    loop {
        match Look::new(fonts, scale) {
            Ok(look) => return look,
            Err(missing) => {
                let path = format!("{DIR}/{}", missing.file());
                let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e} (run ./dev.sh build)"));
                fonts.add(data).expect("not a font file");
            }
        }
    }
}

type Poke = fn(Point) -> Event;

fn hover(at: Point) -> Event {
    Event::Move(at)
}

fn press(at: Point) -> Event {
    Event::Down(at, Mouse::Left, Mods::default())
}

// 部品を1つだけ置いた面に、操作を当てる（1つの面で押せる部品は1つなので、部品ごとに分ける）
fn one(fonts: &Fonts, look: Look, rect: Rect, widget: impl Widget, pokes: &[Poke]) -> Panel {
    let mut panel = Panel::new(look, skin::FACE);
    panel.add(rect, widget);
    for poke in pokes {
        panel.event(fonts, poke(Point { x: rect.x + 4, y: rect.y + rect.h / 2 }));
    }
    panel
}

// 部品の望む大きさで、x から右へ並べる
fn place(panel: &mut Panel, fonts: &Fonts, x: &mut i32, y: i32, widget: impl Widget) -> Id {
    let look = panel.look;
    let size = widget.size(fonts, look);
    let id = panel.add(Rect::new(*x, y + (look.px(22) - size.h) / 2, size.w, size.h), widget);
    *x += size.w + look.px(8);
    id
}

fn sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(460) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let mut panels = Vec::new();

    let states: [(&str, &[Poke]); 4] = [("通常", &[]), ("ホバー", &[hover]), ("押下", &[hover, press]), ("無効", &[])];
    for (column, (name, pokes)) in states.into_iter().enumerate() {
        let x = px(12 + 100 * column as i32);
        let disabled = name == "無効";
        let mut button = Button::new(name);
        button.disabled = disabled;
        panels.push(one(&fonts, look, Rect::new(x, px(12), px(72), px(22)), button, pokes));
        let mut check = Checkbox::new("起動音", true);
        check.disabled = disabled;
        panels.push(one(&fonts, look, Rect::new(x, px(44), px(80), px(20)), check, pokes));
        let mut radio = Radio::new("100%", true);
        radio.disabled = disabled;
        panels.push(one(&fonts, look, Rect::new(x, px(72), px(80), px(20)), radio, pokes));
        let mut slider = Slider::new(0, 10, 6);
        slider.disabled = disabled;
        panels.push(one(&fonts, look, Rect::new(x, px(100), px(88), px(22)), slider, pokes));
    }

    // 既定のボタン。2行目は Tab を2回押した後（キーボードでのフォーカス）
    for (y, tabs) in [(140, 0), (168, 2)] {
        let mut panel = Panel::new(look, skin::FACE);
        let mut x = px(12);
        let ok = place(&mut panel, &fonts, &mut x, px(y), Button::new("OK"));
        let cancel = place(&mut panel, &fonts, &mut x, px(y), Button::new("キャンセル"));
        place(&mut panel, &fonts, &mut x, px(y), Checkbox::new("拡張子", tabs != 0));
        place(&mut panel, &fonts, &mut x, px(y), Slider::new(0, 10, 3));
        panel.set_default(ok);
        panel.set_cancel(cancel);
        for _ in 0..tabs {
            panel.event(&fonts, Event::Key(Key::Tab, Mods::default()));
        }
        panels.push(panel);
    }

    panels.push(files(&fonts, look, Rect::new(px(12), px(204), px(396), px(123)), true).0);
    panels.push(files(&fonts, look, Rect::new(px(12), px(336), px(396), px(112)), false).0);

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in &mut panels {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/ui-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// メニュー。左はキーで開いた所、右はマウスで開いて項目に乗せた所、下は一覧の右クリック
fn menu_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(396) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let key = |key| Event::Key(key, Mods::default());
    let file = vec![
        Item::new(1, "新規").shortcut("Ctrl+N"),
        Item::new(2, "開く...").shortcut("Ctrl+O"),
        Item::new(3, "保存").shortcut("Ctrl+S").disabled(true),
        Item::separator(),
        Item::new(4, "終了"),
    ];
    let view = vec![
        Item::new(5, "アイコン"),
        Item::new(6, "一覧").checked(true),
        Item::separator(),
        Item::new(7, "拡張子を表示").checked(true),
        Item::new(8, "隠しファイルを表示"),
    ];
    let menus = || vec![("ファイル".into(), file.clone()), ("編集".into(), vec![Item::new(9, "コピー")])];

    let mut keyboard = Panel::new(look, skin::FACE);
    keyboard.add(Rect::new(px(12), px(12), px(190), px(22)), MenuBar::new(menus()));
    keyboard.event(&fonts, key(Key::Alt));
    keyboard.event(&fonts, key(Key::Down));
    keyboard.event(&fonts, key(Key::Down));

    let mut mouse = Panel::new(look, skin::FACE);
    let bar = Rect::new(px(218), px(12), px(190), px(22));
    mouse.add(bar, MenuBar::new(vec![("表示".into(), view), ("ヘルプ".into(), vec![Item::new(10, "バージョン情報")])]));

    let (mut list, id) = files(&fonts, look, Rect::new(px(12), px(150), px(396), px(123)), true);
    let at = Point { x: px(130), y: px(150 + 21 + 50) };
    if let Some((_, Message::Menu(at))) = list.event(&fonts, Event::Down(at, Mouse::Right, Mods::default())) {
        let items = vec![
            Item::new(1, "開く"),
            Item::separator(),
            Item::new(2, "切り取り").shortcut("Ctrl+X"),
            Item::new(3, "コピー").shortcut("Ctrl+C"),
            Item::new(4, "貼り付け").shortcut("Ctrl+V").disabled(true),
            Item::separator(),
            Item::new(5, "名前の変更").shortcut("F2"),
            Item::new(6, "削除").shortcut("Del"),
        ];
        list.popup(&fonts, id, items, at);
    }

    mouse.event(&fonts, Event::Down(Point { x: bar.x + px(10), y: bar.y + px(10) }, Mouse::Left, Mods::default()));
    mouse.event(&fonts, Event::Move(Point { x: bar.x + px(60), y: bar.bottom() + px(4 + 22 * 4 + 8 - 11) }));
    list.event(&fonts, Event::Move(Point { x: at.x + px(60), y: at.y + px(4 + 22 * 2 + 8 + 11) }));

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in [&mut keyboard, &mut mouse, &mut list] {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/menu-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// 入力欄。1段目は状態、2段目は Tab で入った所と日本語の変換中、下は複数行
fn text_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(300) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let mut panels = Vec::new();
    let click = |panel: &mut Panel, fonts: &Fonts, x: i32, y: i32, mods: Mods| {
        panel.event(fonts, Event::Down(Point { x, y }, Mouse::Left, mods));
        panel.event(fonts, Event::Up(Point { x, y }, Mouse::Left));
    };
    let shift = Mods { shift: true, ..Mods::default() };

    let states: [(&str, &[Poke]); 4] = [("通常", &[]), ("ホバー", &[hover]), ("フォーカス", &[]), ("無効", &[])];
    for (column, (name, pokes)) in states.into_iter().enumerate() {
        let rect = Rect::new(px(12 + 100 * column as i32), px(12), px(88), px(22));
        let mut field = TextField::new(name);
        field.disabled = name == "無効";
        let mut panel = one(&fonts, look, rect, field, pokes);
        if name == "フォーカス" {
            // 「ォーカ」を選ぶ
            click(&mut panel, &fonts, rect.x + px(7 + 12), rect.y + px(10), Mods::default());
            click(&mut panel, &fonts, rect.x + px(7 + 48), rect.y + px(10), shift);
        }
        panels.push(panel);
    }

    let mut address = TextField::new("/写真/2026");
    address.icon = Some(icon("folder"));
    let mut panel = Panel::new(look, skin::FACE);
    panel.add(Rect::new(px(12), px(44), px(188), px(22)), address);
    panel.event(&fonts, Event::Key(Key::Tab, Mods::default()));
    panels.push(panel);

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(212), px(44), px(196), px(22));
    panel.add(rect, TextField::new("あしたは"));
    click(&mut panel, &fonts, rect.right() - px(10), rect.y + px(10), Mods::default());
    panel.edit(&fonts, Edit::Compose("今日はいいてんき", Some(0..9)));
    panels.push(panel);

    let text = "Kingy のメモ帳です。幅に合わせて折り返します。\n\n・英語は word の切れ目で折り返す: The quick brown fox jumps over the lazy dog.\n・Shift を押しながら矢印で選ぶ\n・Ctrl+Z で取り消す\n・Ctrl+C / Ctrl+X / Ctrl+V\n・ホイールで送る\n・最後の行";
    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(12), px(78), px(260), px(210));
    panel.add(rect, TextArea::new(text));
    click(&mut panel, &fonts, rect.x + px(7 + 60), rect.y + px(4 + 8), Mods::default());
    click(&mut panel, &fonts, rect.x + px(7 + 96), rect.y + px(4 + 16 * 3 + 8), shift);
    panels.push(panel);

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(284), px(78), px(124), px(100));
    panel.add(rect, TextArea::new(text));
    panel.event(&fonts, Event::Wheel(Point { x: rect.x + 20, y: rect.y + 20 }, 2));
    panel.event(&fonts, Event::Move(Point { x: rect.x + 20, y: rect.y + 20 }));
    panels.push(panel);

    let mut off = TextArea::new("無効\n2行目");
    off.disabled = true;
    panels.push(one(&fonts, look, Rect::new(px(284), px(188), px(124), px(100)), off, &[]));

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in &mut panels {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/text-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// 選択欄とタブ。1段目は選択欄の状態、左は設定の画面で選択欄を開いた所、右はキーで隣のタブへ移った所
fn form_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(260) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let mut panels = Vec::new();
    let key = |key| Event::Key(key, Mods::default());

    let states: [(&str, &[Poke]); 4] = [("通常", &[]), ("ホバー", &[hover]), ("フォーカス", &[]), ("無効", &[])];
    for (column, (name, pokes)) in states.into_iter().enumerate() {
        let mut select = Select::new(&[name, "English"], 0);
        select.disabled = name == "無効";
        let mut panel =
            one(&fonts, look, Rect::new(px(12 + 100 * column as i32), px(12), px(88), px(22)), select, pokes);
        if name == "フォーカス" {
            panel.event(&fonts, key(Key::Tab));
        }
        panels.push(panel);
    }

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(12), px(46), px(250), px(170));
    let tabs = panel.add(rect, Tabs::new(&["全般", "表示", "詳細"]));
    let page = Tabs::page(look, rect);
    let row = |index: i32, x: i32, w: i32| Rect::new(page.x + px(x), page.y + px(30 * index), px(w), px(22));
    let language = panel.add(row(0, 0, 60), Label::new("言語"));
    let select = panel.add(row(0, 60, 130), Select::new(&["日本語", "English", "中文"], 0));
    let sound = panel.add(row(1, 0, 190), Checkbox::new("起動音を鳴らす", true));
    let volume = panel.add(row(2, 0, 60), Label::new("音量"));
    let slider = panel.add(row(2, 60, 130), Slider::new(0, 10, 7));
    let hidden = panel.add(row(0, 0, 190), Checkbox::new("拡張子を表示", true));
    panel.pages(tabs, &[&[language, select, sound, volume, slider], &[hidden]]);
    let ok =
        panel.add(Rect::new(rect.right() - px(72 + 8 + 80), rect.bottom() + px(10), px(72), px(22)), Button::new("OK"));
    panel.add(Rect::new(rect.right() - px(80), rect.bottom() + px(10), px(80), px(22)), Button::new("キャンセル"));
    panel.set_default(ok);
    let at = Point { x: row(0, 60, 130).x + px(100), y: row(0, 0, 0).y + px(10) };
    panel.event(&fonts, Event::Down(at, Mouse::Left, Mods::default()));
    panel.event(&fonts, Event::Up(at, Mouse::Left));
    panel.event(&fonts, Event::Move(Point { x: at.x - px(60), y: at.y + px(11 + 4 + 22) }));
    panels.push(panel);

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(274), px(46), px(134), px(110));
    let tabs = panel.add(rect, Tabs::new(&["全般", "表示"]));
    let page = Tabs::page(look, rect);
    let first = panel.add(Rect::new(page.x, page.y, px(100), px(20)), Checkbox::new("起動音", true));
    let second = panel.add(Rect::new(page.x, page.y, px(100), px(20)), Radio::new("一覧", true));
    let third = panel.add(Rect::new(page.x, page.y + px(24), px(100), px(20)), Radio::new("アイコン", false));
    panel.pages(tabs, &[&[first], &[second, third]]);
    panel.group(&[second, third]);
    panel.event(&fonts, key(Key::Tab));
    panel.event(&fonts, key(Key::Right));
    panel.event(&fonts, Event::Move(Point { x: rect.x + px(20), y: rect.y + px(12) }));
    panels.push(panel);

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in &mut panels {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/form-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// ツリー。左はキーで動かしている所、中はフォーカスがなくてポインターが乗っている所、右は行が収まらない所
fn tree_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(172) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let mut panels = Vec::new();
    let key = |key| Event::Key(key, Mods::default());
    let tree = || {
        let mut tree = Tree::new(vec![
            Node::new("USB", 0).icon(0).expanded(true),
            Node::new("写真", 1).icon(1).expanded(true),
            Node::new("2025", 2).icon(1),
            Node::new("2026", 2).icon(1),
            Node::new("書類", 1).icon(1),
            Node::new("音楽", 1).icon(1),
            Node::new("夏", 2).icon(1),
            Node::new("システム", 0).icon(1),
        ]);
        tree.icons = vec![icon("usb-drive"), icon("folder")];
        tree
    };

    let mut panel = Panel::new(look, skin::FACE);
    let id = panel.add(Rect::new(px(12), px(12), px(124), px(148)), tree());
    panel.get_mut::<Tree>(id).unwrap().select(3);
    panel.event(&fonts, key(Key::Tab));
    panel.event(&fonts, key(Key::Down));
    panels.push(panel);

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(148), px(12), px(124), px(148));
    let id = panel.add(rect, tree());
    panel.get_mut::<Tree>(id).unwrap().select(1);
    panel.event(&fonts, Event::Move(Point { x: rect.x + px(60), y: rect.y + px(1 + 20 * 3 + 10) }));
    panels.push(panel);

    let mut panel = Panel::new(look, skin::FACE);
    let rect = Rect::new(px(284), px(12), px(124), px(102));
    let id = panel.add(rect, tree());
    panel.get_mut::<Tree>(id).unwrap().nodes[5].expanded = true;
    panel.event(&fonts, Event::Wheel(Point { x: rect.x + 20, y: rect.y + 20 }, 1));
    panels.push(panel);

    let mut off = tree();
    off.disabled = true;
    panels.push(one(&fonts, look, Rect::new(px(284), px(118), px(124), px(42)), off, &[]));

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in &mut panels {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/tree-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// 小物。1段目は絵だけのボタン（通常・無効・乗せてツールチップが出た所・押している所）と場所の欄、
// 2段目は進み具合の棒、下端はステータスバー
fn small_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(420) as usize, px(128) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let mut panels = Vec::new();
    let tool = |index: i32| Rect::new(px(12 + 26 * index), px(12), px(24), px(22));

    let mut panel = Panel::new(look, skin::FACE);
    panel.add(tool(0), ToolButton::new(icon("back")));
    let mut forward = ToolButton::new(icon("forward"));
    forward.disabled = true;
    panel.add(tool(1), forward);
    let up = panel.add(tool(2), ToolButton::new(icon("up")));
    panel.set_tip(up, "上へ");
    let mut field = TextField::new("USB/写真");
    field.icon = Some(icon("folder"));
    panel.add(Rect::new(px(130), px(12), px(278), px(22)), field);
    for (value, x) in [(0, 12), (6, 148), (10, 284)] {
        panel.add(Rect::new(px(x), px(72), px(124), px(16)), Progress::new(value, 10));
    }
    let status = Rect::new(0, height as i32 - px(22) - look.line(), width as i32, px(22) + look.line());
    panel.add(status, StatusBar::new(&["5 個の項目", "1 個を選択", "1.2 KB"]));
    panel.event(&fonts, Event::Tick(0));
    panel.event(&fonts, Event::Move(Point { x: tool(2).x + px(12), y: tool(2).y + px(11) }));
    panel.event(&fonts, Event::Tick(500));
    panels.push(panel);
    panels.push(one(&fonts, look, tool(3), ToolButton::new(icon("up")), &[press]));

    let mut canvas = Canvas::new(&mut pixels, width, height, &mut fonts, look);
    for panel in &mut panels {
        panel.paint(&mut canvas, true);
    }
    let path = format!("{out}/small-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

// ダイアログ。左は一覧の上に出した「削除」（キーボードで操作中）、右は前面にないウィンドウの「開けませんでした」
fn dialog_sheet(out: &str, scale: i32) {
    let mut fonts = Fonts::new();
    let look = look(&mut fonts, scale);
    let px = |v: i32| look.px(v);
    let (width, height) = (px(520) as usize, px(230) as usize);
    let mut pixels = vec![skin::FACE; width * height];
    let warning = || {
        let image = image::decode(&std::fs::read(format!("{ICONS}/warning-32.png")).unwrap(), None).unwrap();
        Icon { width: image.width as usize, height: image.height as usize, pixels: image.pixels }
    };
    // ダイアログは描く先の中央に出るので、場面ごとに別の面に描いてから並べる
    let mut place = |fonts: &mut Fonts, panel: &mut Panel, x: i32, w: i32| {
        let mut part = vec![skin::FACE; w as usize * height];
        panel.paint(&mut Canvas::new(&mut part, w as usize, height, fonts, look), true);
        for (y, row) in part.chunks(w as usize).enumerate() {
            pixels[y * width + x as usize..][..w as usize].copy_from_slice(row);
        }
    };

    let (mut panel, list) = files(&fonts, look, Rect::new(px(8), px(8), px(304), px(214)), true);
    panel.paint(
        &mut Canvas::new(&mut vec![0; px(320) as usize * height], px(320) as usize, height, &mut fonts, look),
        true,
    );
    let choices = [Choice::new("削除", 1), Choice::new("キャンセル", 2).default().cancel()];
    let dialog = Dialog::new(&fonts, look, "削除", Some(warning()), "2 個の項目を削除しますか？", &choices);
    panel.dialog(&fonts, list, dialog);
    place(&mut fonts, &mut panel, 0, px(320));

    let mut panel = Panel::new(look, skin::FACE);
    let owner = panel.add(Rect::new(px(8), px(8), px(72), px(22)), Button::new("開く"));
    let dialog =
        Dialog::new(&fonts, look, "Explorer", Some(warning()), "開けませんでした", &[Choice::new("OK", 1).default()]);
    panel.dialog(&fonts, owner, dialog);
    panel.event(&fonts, Event::Blur);
    place(&mut fonts, &mut panel, px(320), px(200));

    let path = format!("{out}/dialog-{scale}.png");
    std::fs::write(&path, canvas::encode_png(width, height, &pixels)).unwrap();
    println!("{path}");
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: sample <out dir>");
    for scale in [100, 150, 200] {
        sheet(&out, scale);
        menu_sheet(&out, scale);
        text_sheet(&out, scale);
        form_sheet(&out, scale);
        tree_sheet(&out, scale);
        small_sheet(&out, scale);
        dialog_sheet(&out, scale);
    }
}
