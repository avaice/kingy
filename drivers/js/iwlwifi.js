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
