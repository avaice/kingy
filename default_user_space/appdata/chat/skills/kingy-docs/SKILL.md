---
name: kingy-docs
description: Kingy の機能、動作環境、対応機器、権限、システムコール、開発ルールに関する質問に答えるときに使う。
---

ユーザースペースの docs/ から質問に関係するページを explorer_read_text で読み、記載を確認してから答える。パスはルートから指定する。

- 概要・機能・動作環境は docs/index.html
- 仕様の目次は docs/specs.html
- 対応機器は docs/hardware.html
- ファームウェアは docs/firmware.html
- 権限は docs/permissions.html
- システムコールは docs/syscalls.html
- コミットメッセージは docs/commit.html

続きが必要なら同じパスで offset に 16384、32768 と順に指定する。
回答には参照したファイル名と該当する見出しを添える。資料を読めない場合や記載がない場合は、その旨を伝える。
