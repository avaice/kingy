// Wi-Fi の初期化。アドレスやポインタを JS 側に持たせない。
function openRadio(device, io, transport) {
    const index = device.index;
    if (io(70, index, transport, io(0, index, 0x40) & ~0xff00) < 0) return null;
    function set(op, ...args) {
        if (io(op, index, ...args) < 0) throw Error("invalid radio setting " + op);
    }
    function text(key, value) {
        for (let i = 0; i < value.length; i++) set(71, key, value.charCodeAt(i));
    }
    return {
        attach(latency, defaultLine) {
            const line = (io(0, index, 12) & 255) || defaultLine;
            return io(72, index, (latency << 8) | line);
        },
        write(offset, value, delay) { set(73, offset, value, +delay); },
        channel(channel, active = false, dwell = 0) { set(74, channel, +active, dwell); },
        firmware(file) { text(1, file); },
        command(group, id, words, requires = [], antenna = false) {
            set(75, group, id, (requires[0] || 0) | ((requires[1] || 0) << 8), +antenna);
            for (const word of words) set(76, word);
        },
        commit(name) {
            text(0, name);
            return io(77, index) >= 0;
        }
    };
}
