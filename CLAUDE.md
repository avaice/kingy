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
- 着手前に期待値を決め、下表の必須確認が通ったら完了。実機確認はしない。
- 失敗はログと差分から原因を直す。テスト専用の分岐で隠さず、原因を直せなければ未確認点とともに報告する。
- 仕様変更以外で期待値を変えない。保存は表示だけでなくファイルの中身を検査し、`skip`（終了コード77）は合格に数えない。

| 変更 | 必須確認 |
|---|---|
| Webアプリ | 対象の `./apprun.sh check <名前>` が `status: test ok` |
| Webアプリの見た目 | 上に加え、[kingy-design-review](.claude/skills/kingy-design-review/SKILL.md) の「直す」が0件 |
| UIライブラリ・描画 | 全Webアプリの `./apprun.sh check <名前>` が合格 |
| `apps/webview` | 全Webアプリの `./apprun.sh check <名前>` と、代表1アプリの `./dev.sh check <名前>` が合格 |
| ネイティブアプリ／カーネル・ブート | `./dev.sh check <名前>` ／ `./dev.sh check` が `check: ok` |
| ドライバ | `./dev.sh check --expect "<初期化の行>"` が合格。QEMUにない機器はビルドのみ確認し、未検証と報告 |
| i3engine本体／参照更新のみ | [i3engineの手順](i3engine/CLAUDE.md)に従い、該当WPT・Test262の回帰0件 ／ 参照更新のみは追加確認なし |

- `dev.sh check` は `--arch x86_64` と `--arch x86` の両方。確認成立後も5秒間エラーがないこと。
- `apprun.sh check` は Cargo で必要な分だけビルドし、画面なしで実行する。画像は見た目の変更時に撮影して確認し、基準画像は管理しない。書式と実行例は [test.json 仕様](docs/test-json.html)。
