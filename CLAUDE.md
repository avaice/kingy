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
- HTML アプリ（webapps/）は、まず Mac 上で `crates/apprun` を使って確かめる。QEMU は最後の確認だけにする
  - `cd crates/apprun && cargo build --profile fast`
  - `crates/apprun/target/fast/apprun webapps/<名前> "text abc" "key Ctrl+s" "click x y" "shot 名前" --out <フォルダ> --lang ja`
  - 手順: `wait <ms>` `key <名前> [回数]` `text` `click` `rclick` `down` `move` `up`（ドラッグ） `wheel <x> <y> <n>` `shot <名前>`
  - コネクタ・音・IME は未対応（報告の unsupported に出る）
- WPT（`i3engine/crates/web` で `cargo run --profile fast --example wpt -- <パス>`）は、必要な範囲だけを新版で流す
  - 実装中: 変更に関係するディレクトリだけを `--compare --no-write` で流す。パスは前方一致なので末尾に `/` を付ける
  - コミット前: 影響しうる広い範囲を `--compare --update` で1回だけ、バックグラウンドで流す。デグレがあれば `results.txt` の更新はコミットしない
  - 旧版のビルドと実行は、デグレが出たときに、落ちたテストだけで行う
