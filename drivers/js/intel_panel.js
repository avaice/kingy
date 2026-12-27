// 915GM〜GM45。すでに動いている LVDS のタイミングを変えずに引き伸ばしを解除する。
function intelPanel(device, io) {
    const gen4 = [0x2a02, 0x2a12, 0x2a42].includes(device.device);
    if (device.class !== 0x030000 || device.vendor !== 0x8086 ||
        !(gen4 || [0x2592, 0x27a2, 0x27ae].includes(device.device))) return false;
    if (io(3, device.index, 0x80000) !== 0) return false;
    const read = reg => io(4, reg);
    const enable = 0x80000000, full = 0xffffffff;
    const lvds = read(0x61180);
    if (!(lvds & enable)) return false;
    io(5, 0x61204, 1);
    if (!(read(0x61230) & enable)) return true;
    const pipe = lvds & (1 << 30) ? 0x1000 : 0;
    const width = (read(0x60000 + pipe) & 4095) + 1;
    const height = (read(0x6000c + pipe) & 4095) + 1;
    const src = read(0x6001c + pipe);
    const w = ((src >>> 16) & 4095) + 1, h = (src & 4095) + 1;
    if (w > width || h > height || (w === width && h === height)) return true;
    const plane = [0, 0x1000].find(n => {
        const ctrl = read(0x70180 + n);
        return (ctrl & enable) && ((ctrl >>> 24) & 3) === (pipe >>> 12);
    });
    if (plane === undefined) return true;
    const pitch = (width * 4 + 63) & ~63;
    const start = read(0x70184 + plane) + (gen4 ? read(0x7019c + plane) : 0);
    if (start + pitch * height > io(9)) return true;
    for (const reg of [0x61180, 0x60000 + pipe, 0x6000c + pipe, 0x6001c + pipe,
                       0x70180 + plane, 0x70184 + plane]) {
        io(6, reg, full, read(reg));
    }
    if (gen4) io(6, 0x7019c + plane, full, read(0x7019c + plane));
    io(6, 0x61230, enable, enable);
    io(7, 0x61230, enable, 0);
    io(7, 0x6001c + pipe, full, ((width - 1) << 16) | (height - 1));
    io(7, 0x70188 + plane, full, pitch);
    if (!gen4) {
        io(7, 0x7018c + plane, full, 0);
        io(7, 0x70190 + plane, full, ((height - 1) << 16) | (width - 1));
    }
    io(7, (gen4 ? 0x7019c : 0x70184) + plane, 0, 0);
    io(8, width, height, pitch);
    return true;
}
