# CLAUDE.md

## 文章
- README・スクリプトのメッセージ・UIには、必要最小限のことだけ書く。冗長な説明文は書かない
- 言わなくても分かること（次にどうすればいいか、など）は書かない
- Kingy と関係ない一般的な前提（BIOS の設定など）は書かない

## 実装
- JavaScript・DOM に関する実装は標準仕様に従い、仕様から外れた独自の挙動を追加しない
- ユーザーの明示的な指示なしに Kingy の UI ライブラリを拡張しない
- コネクタは、ファイル・設定・ネットワーク上の情報を扱い、結果を文字で返すものにする。画面や音を操作するもの、作業を中断させるもの、会話の外で動くものは作らない

## コミット
- メッセージは docs/commit.html に従う（`.githooks/commit-msg` が検査する）

## 動作確認
- 完了は、変更に応じた次の確認が通ったとき。実機での確認はしない
- 確認が落ちたら、ログと差分から原因を特定し、原因を直す。原因が分からないまま、症状を抑える変更や、確認のときだけ通る分岐を入れない
- test.json・expect の画像・--expect の行は、確認を通すために変えない。仕様が変わったときだけ変え、報告に理由を書く
- 原因を直せないときは、そこで止めて、分かったことと分からないことを報告する
- 何を確かめるか（test.json の expect、--expect の行）は実装の前に決め、最後の報告に結果と、自分では確かめられなかったことを書く

| 変えたもの | 確認 | 合格条件 |
|---|---|---|
| webapps/<名前> | そのアプリの test.json を apprun で流す | `status: test ok`（expect が全部一致し、console にエラーが出ない） |
| UI ライブラリ・i3engine の描画 | 全アプリの test.json を apprun で流す | 全アプリで上と同じ |
| apps/webview | 全アプリの test.json を apprun で流し、`./dev.sh check <webapps の1つ>` を両アーキで | apprun は上と同じ。QEMU はそのアプリの test.json が通る |
| apps/<名前>（ネイティブ） | `./dev.sh check <名前>` を両アーキで | `check: ok`（`open <名前>` が出て、5 秒 crash・exit・panic・out of memory が出ない） |
| カーネル・ブートローダー | `./dev.sh check` を両アーキで | `check: ok`（60 秒以内に `home: ready` が出て、そのあと 5 秒、悪い行が出ない） |
| ドライバ | `./dev.sh check --expect "<初期化の行>"` を両アーキで | `check: ok`（`home: ready` と初期化の行が両方出て、そのあと 5 秒、悪い行が出ない）。QEMU に無い機器は、ビルドが通ることだけを確かめ、報告に未確認と書く |
| i3engine の中身 | i3engine の CLAUDE.md に従い、関係する WPT・test262 を `--compare` で | デグレ 0 件 |
| i3engine のサブモジュールを上げるだけ | なし | — |

両アーキは `--arch x86_64` と `--arch x86`。

### apprun
- `cd crates/apprun && cargo build --profile fast`（Mac・Linux）
- `crates/apprun/target/fast/apprun webapps/<名前> --test --out <フォルダ>`: test.json を流す。撮った画面は <フォルダ> に出る
- 手順を直接渡すとき: `apprun webapps/<名前> "text abc" "key Ctrl+s" "click x y" "shot 名前" --out <フォルダ> --lang ja`
  - 手順: `wait <ms>` `key <名前> [回数]` `text` `click` `rclick` `down` `move` `up`（ドラッグ） `wheel <x> <y> <n>` `shot <名前>`
  - 要素で押す `click <セレクタ>`・`click text=<文字>` は --test（test.json）のときだけ
  - コネクタ・音・IME は未対応（報告の unsupported に出る）

### ./dev.sh check
- QEMU を画面なしで、まっさらなディスク（build/check.img）で起動し、COM1 のログで合否を決める
- アプリ名を付けると、そのアプリを開く。test.json があれば流し、撮った画面を build/check/<名前>/ に出す
- `--expect "<行>"` で、ログに出るべき行を足す
- panic・crash・exit・out of memory・ドライバの拒否・時間切れで失敗し、ログの末尾を出す

### test.json
- 保存を確かめる場合は `{"file": "memo/note.txt", "is": "hello"}` でユーザー領域のファイルを確認する。内容は改行も含めて一致させる。
- 有効な expect がない場合は `test skip`（QEMU は `check: skip`）、終了コードは77。合格に数えない。
- 端末のタイムゾーンで基準画像が変わる場合は `TZ=UTC` を付けて apprun を実行する。
- webapps/<名前>/test.json に、手順と期待する結果を書く。expect の画像は webapps/<名前>/test/<shot の名前>.png
  `{"argument": "test/a.txt", "steps": ["text abc", "click #file-ok", "shot saved"], "expect": [{"shot": "saved"}, {"text": "#s-name", "is": "a.txt"}]}`
- 押す所は、なるべく要素で書く（`click #id`・`click text=保存`）。座標は、要素で指せないとき（WebTraveler が開いたページの中、kingy.dialog のダイアログなど）だけにする
- 書き方の詳細は apps/webview/src/test.rs の先頭
- 時刻は 2026-01-01 00:00 UTC から始まる仮の時計で、apprun と QEMU で同じ画面になる。QEMU で映るものが違う画面（CPU・ほかのアプリなど）は `"only": "apprun"` にする
- 画像は、新しく作るときと、見た目を変えたときだけ、apprun --test で撮ったものに置き換える
