# JS ドライバの試験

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

既存の KDRV はこの制限の対象外。JS に BAR、DMA、割り込みの制御権は渡さない。

## 確認

```sh
./dev.sh check drivertest --arch x86
./dev.sh check drivertest --arch x86_64 --cores 2
```
