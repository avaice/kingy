# ui

Kingy の UI 部品。部品は状態を持ち、渡された矩形に描き、入力を受けて、起きたことを返す。依存は `font` だけ、`no_std` + `alloc`、浮動小数点なし。

```rust
let look = ui::Look::new(&mut fonts, scale)?; // scale は 100 で等倍
let mut panel = ui::Panel::new(look, ui::skin::FACE);
let save = panel.add(rect, ui::Button::new("保存"));
panel.set_default(save);

// 入力を配る。フォーカス、Tab、Enter、Esc は Panel がまとめる
if let Some((id, ui::Message::Click)) = panel.event(&fonts, event) {
    if id == save { /* ... */ }
}
// 時刻（ミリ秒）も送る。押しっぱなしの繰り返し、ダブルクリック、カーソルの点滅に使う
panel.event(&fonts, ui::Event::Tick(now));

// 変わった部品だけ描き直す。pixels は 0x00RRGGBB で1行が width 個
let mut canvas = ui::Canvas::new(pixels, width, height, &mut fonts, look);
let dirty = panel.paint(&mut canvas, false);
```

部品は `Button`・`Checkbox`・`Radio`・`Slider`・`Scrollbar`・`List`・`MenuBar`・`Label`・`TextField`・`TextArea`・`Select`・`Tabs`・`Tree`・`ToolButton`・`Progress`・`StatusBar`。

ダイアログは面の中央に重ねて出す。閉じるまで、下の部品は操作できない。

```rust
let choices = [ui::Choice::new("削除", 1), ui::Choice::new("キャンセル", 2).default().cancel()];
panel.dialog(&fonts, delete, ui::Dialog::new(&fonts, look, "削除", Some(icon), "削除しますか？", &choices));
// 押されたら panel.event が Some((delete, Message::Answer(1))) を返す
```

入力欄を付けると、答えたときの字は `panel.answer_text()` で読める。

```rust
let dialog = ui::Dialog::new(&fonts, look, "名前の変更", None, "新しい名前", &choices).field(&fonts, "memo.txt");
```

ツールチップは、部品に説明を付けておくと出る。

```rust
panel.set_tip(back, "戻る");
```

ツリーの行は、子を親のすぐ後ろに `depth` を1つ深くして並べる。選ぶと `Message::Select`、開閉すると `Message::Change` が届く。

```rust
let tree = ui::Tree::new(vec![ui::Node::new("USB", 0).expanded(true), ui::Node::new("写真", 1)]);
```

タブは、ページの枠も描く。ページの部品はタブの矩形の中に、タブより後に置く。

```rust
let tabs = panel.add(rect, ui::Tabs::new(&["全般", "表示"]));
let page = ui::Tabs::page(look, rect); // 部品を置ける範囲
let sound = panel.add(ui::Rect::new(page.x, page.y, 160, 20), ui::Checkbox::new("起動音", true));
panel.pages(tabs, &[&[sound], &[/* 表示のページの部品 */]]); // 選んだページの部品だけが出る
```

メニューは、選ぶと `Message::Command(項目の id)` が届く。右クリックメニューは `Message::Menu(場所)` を受けて出す。

```rust
let bar = panel.add(rect, ui::MenuBar::new(vec![("ファイル".into(), vec![ui::Item::new(SAVE, "保存").shortcut("Ctrl+S")])]));
match panel.event(&fonts, event) {
    Some((_, ui::Message::Command(SAVE))) => { /* ... */ }
    Some((id, ui::Message::Menu(at))) => panel.popup(&fonts, id, items, at),
    _ => {}
}
```

入力欄のコピーと貼り付けは `panel.clipboard` を使う。メニューから字を操作するときと、日本語入力は `panel.edit`。

```rust
panel.edit(&fonts, ui::Edit::Paste);
// 日本語入力：フォーカスが入力欄のとき（panel.composing() が Some）、未確定の文字列を渡す。範囲は変換中の文節
panel.edit(&fonts, ui::Edit::Compose("今日はいいてんき", Some(0..9)));
// 確定
panel.edit(&fonts, ui::Edit::Compose("", None));
panel.edit(&fonts, ui::Edit::Insert("今日はいい天気"));
```

部品だけを使うなら `Widget` の `size` / `paint` / `event` を直接呼ぶ（矩形とフォーカスは呼ぶ側が決める）。

```sh
cargo test                                   # build/fonts（./dev.sh build で焼く）がなければ飛ばす
cargo run --example sample -- <出力フォルダ>  # 見本の PNG（100%・150%・200%）
```
