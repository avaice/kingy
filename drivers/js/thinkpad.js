// 音量キーを EC が直接処理する ThinkPad。生の値のうち、有効なものだけを登録する。
function thinkpad(device, io) {
    if (device.class !== 0x060100) return false;
    const owner = io(0, device.index, 0x2c) & 0xffff;
    if (owner !== 0x17aa && owner !== 0x1014) return false;
    for (let level = 0; level <= 14; level++) {
        io(1, level, level, 14, 0);
        io(1, level | 0x40, level, 14, 1);
    }
    return io(2, 0x30) === 1;
}
