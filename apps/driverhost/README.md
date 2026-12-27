# JS ドライバの作成と導入

AI Chat は起動時の PCI 一覧を `driverhost_list_devices` で取得し、`driverhost_test_driver` の `source` に同期関数の本体を渡せる。ネイティブアプリから呼ぶ名前は `driverhost.list_devices` と `driverhost.test_driver`。

```js
return devices.filter(d => d.vendor === 0x8086 && d.class === 0x020000);
```

各要素に `vendor`、`device`、`class`（24 ビット）、`revision` がある。クラスで絞った一覧が `wifi.devices`（0x028000、無線 LAN 以外も含む）と `display.devices`（基本クラス 3）。ホットプラグは反映されない。

## 記録したデータを使う

```js
return replay([
    ["read", 8, 0],
    ["read", 8, 1],
    ["write", 12, 42]
], regs => {
    for (let i = 0; i < 10; i++) {
        if (regs.read32(8) & 1) {
            regs.write32(12, 42);
            return true;
        }
    }
    return false;
});
```

各行は操作、バイト単位のオフセット、符号なし 32 ビット値。読み出しは記録値を返す。操作順・アドレス・書き込み値が異なる場合や未消化の行があれば例外になる。実機にはアクセスしない。

- `wifi.beacon(bytes)` は FCS を除いたビーコンかプローブ応答から BSSID、SSID のバイト列、DS チャンネル、RSN 要素の有無、プライバシービットを返す。SSID とチャンネルは要素がなければ null。
- `display.timings(bytes)` は EDID 基本ブロックのチェックサムを検査して詳細タイミングを返す。拡張ブロックは読まない。
- どちらも入力は Uint8Array。

## 制限と失敗時の挙動

呼び出しごとに独立した Ring 3 サービスが起動する。ファイル、通信、画面、別サービスの呼び出し、スレッド生成は許可しない。試験結果は信頼できない入力として扱う。合格しても自動インストールしない。

リクエストは 64 KiB、ソースは 32 KiB、JSON 化した戻り値は 16 KiB まで。成功時は `{"result":値}`、例外時は `{"error":"説明"}`。5 秒の期限を超えると `timeout`、予約領域のページ割り当てで常駐ヒープの上限 32 MiB に達すると `memory limit`。VM の異常終了など返答が届かない場合も呼び出し側では失敗として扱う。

## AI Chat から導入する

1. `driverhost_driver_sdk` で関数の引数と制限を確認する。USB の場合は `driverhost_list_hid` で接続時の識別子、インターフェイス番号、レポート記述子の先頭 256 バイトまでを取得する。キー入力は返さない。
2. `driverhost_test_driver` でサンプルを検査する。例えば次の例は QEMU の USB マウスの移動量を符号付きで読む。

```js
const profile = hid.pointer(0x0627, 1, 0, 0, b => {
    if (b.length < 3) return null;
    return {buttons: b[0] & 7, dx: b[1] << 24 >> 24, dy: b[2] << 24 >> 24};
});
return hid.decode([1, 10, 255, 0]); // [1, 10, -1, 0]
```

3. `driverhost_list_drivers` で 0〜7 の空きスロットを選ぶ。上の最終行を `return profile;` に替え、`driverhost_install_driver` に `slot` と `source` を渡す。別プロセスで再検査した後、次回起動用に保存する。試験中の VM は引き継がない。
4. 再起動後に一覧で状態を確認する。`driverhost_driver_source` は `slot` と `version`（active、previous、pending）で保存したコードを読み出す。`driverhost_manage_driver` は `slot` と `action`（disable、enable、rollback、remove）で次回起動時の扱いを指定する。rollback は保留中ならそれを取り消し、保留がなければ前版を次回の候補にする。

`hid.pointer` は接続中、対象レポートごとに独立したワーカー内の同じ VM で処理する。割り込みでは最大 16 件のキューに入れるだけで応答を待たない。各レポートの処理期限は 250 ミリ秒。失敗時は押下状態を解除し、標準デコーダがあればそちらに戻す。キーボードは対象外。`hid.mouse` は固定ビット配置、`audio.gain` と `display.backlight` は 17 点の変換表、`wifi.scan` は滞在時間、タイムアウト、試行回数を登録する。

起動時は試す版を開始中として記録し、ホーム画面の準備完了後に確定する。起動途中で止まった場合は次回起動時にその版を避ける。保存領域には 2 版分のソースを置く。

## 同梱ドライバと権限

`drivers/js` の 10 個のドライバはビルド時にホストに含める。カーネルがホストの署名を検証し、種類ごとに別プロセスで起動する。サービスの呼び出しにも同じイメージを使うため、ホストの更新は再起動時に反映される。署名付きの起動経路でのみ、対象クラスに限定した機器操作を許す。Wi-Fi 接続時にも JS を起動する。DMA の割り当て、割り込み、パケットの送受信、無線チップや SPI の低レベル処理にはネイティブコードを使う。

AI Chat が生成した JS はこの署名付き経路を使えない。任意の BAR、DMA、割り込みや未対応のバスを直接操作するドライバを追加するには、信頼される機器操作の拡張と再ビルドが必要。タイムアウトはユーザー空間の暴走に対するもので、機器自体やカーネルの障害を防ぐ保証はない。

## 確認

```sh
node drivers/js/test.mjs
./dev.sh check drivertest --arch x86
./tools/check_drivers.sh x86
./dev.sh check drivertest --arch x86_64 --cores 2
./tools/check_drivers.sh x86_64
```
