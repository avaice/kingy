function iwlwifi(device, io) {
    if (device.class !== 0x028000 || device.vendor !== 0x8086 || device.device !== 0x2723) return false;
    const radio = openRadio(device, io, 2);
    if (!radio) return false;
    radio.firmware("iwlwifi-cc-a0-77.ucode");
    // MCC_UPDATE のチャンネル表と同じ順。実行時には許可されたものだけを使う。
    for (let ch = 1; ch <= 14; ch++) radio.channel(ch);
    for (let ch = 36; ch <= 144; ch += 4) radio.channel(ch);
    for (let ch = 149; ch <= 181; ch += 4) radio.channel(ch);
    // NVM の読み出し後に送る。最後の配列は必要なファームウェア機能のビット番号。
    radio.command(0, 0x98, [0], [], true); // TX_ANT_CONFIGURATION
    radio.command(0, 0x9b, [1, 16]);       // BT_CONFIG
    radio.command(2, 1, [1, 0], [37]);     // SOC_CONFIGURATION
    radio.command(5, 0, [0], [12]);        // DQA_ENABLE
    radio.command(4, 4, [0,0,0,0,0], [74, 75]); // TEMP_REPORTING_THRESHOLDS
    radio.command(0, 0x77, [0]);           // POWER_TABLE
    return radio.commit("Intel Wi-Fi 6 AX200");
}

const intelStation = {
    offChannel: true,
    power(step) {
        if (step(40)) return;
        step(2);
        const versions = step(41);
        const cap = n => !!(step(42, n >>> 5) & (1 << (n & 31)));
        // TX_CMD 8 以前は CCK と OFDM の指定が異なる。
        step(43, (versions & 255) > 8 ? 0x41004000 : 0x400d420a);
        step(44); // INIT_EXTENDED_CFG
        step(45); // NVM_ACCESS_COMPLETE
        const regulatory = step(46) && cap(1);
        step(47); // 起動時に登録したファームウェア命令
        let offset = versions & (1 << 24) ? 28 : 24;
        let stride = offset === 28 ? 4 : 2;
        if (regulatory) {
            step(48, +!!((versions & (1 << 25)) || cap(29)));
            offset = ((versions >>> 8) & 255) >= 8 ? 24 : cap(89) ? 20 : 16;
            stride = 4;
        }
        step(49, offset | stride << 8 | regulatory << 16 | cap(48) << 17);
        step(50, (versions >>> 16) & 255);
    },
    search(step) { return step(3); },
    prepare(step) {
        step(20); // MAC を追加
        step(21); // ビーコンフィルター
        step(22); // リンクを追加
        step(23); // チャンネル
        step(24); // 受信チェーン
        step(25); // リンクを有効にする
        step(26); // レート、QoS
        step(27); // AP
        step(28); // 管理キュー
        step(29); // データキュー
    },
    associated(step) {
        step(30); // AID
        step(31); // MAC の更新
        step(32); // ビーコン時刻
        step(33); // マルチキャスト
        step(34); // 省電力
    },
    connected(step) { step(35); } // レート制御
};
