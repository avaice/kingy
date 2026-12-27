// Intel ICH〜ICH4。コーデックと PCM 出力の初期化。
function ac97(device, io) {
    if (device.class !== 0x040100 || device.vendor !== 0x8086 ||
        ![0x2415,0x2425,0x2445,0x2485,0x24c5].includes(device.device)) return false;
    if (io(20,device.index,device.device === 0x24c5 ? 256 : 0) !== 0) return false;
    const read = (reg, width) => io(21,1,reg,width);
    const write = (reg, width, value) => io(22,1,reg,width,value);
    const pause = us => io(27,us);
    function wait(test) {
        for (let retry = 0; retry < 1000; retry++) {
            if (test()) return true;
            pause(1000);
        }
        return false;
    }
    const ready = () => read(0x30,4) & 256;
    write(0x2c,4,read(0x2c,4) & 2 ? 6 : 2);
    if (!wait(() => !(read(0x2c,4) & 4)) || !wait(ready)) {
        write(0x2c,4,0);
        pause(10);
        write(0x2c,4,2);
        if (!wait(ready)) return false;
    }
    function codec(reg, value) {
        io(28,1,0x34,1,0);
        return value === undefined ? io(21,0,reg,2) : io(22,0,reg,2,value);
    }
    codec(0,0);
    codec(0x26,0);
    if (!wait(() => (codec(0x26) & 15) === 15)) return false;
    codec(0x18,0x0808);
    for (const reg of [2,4,6]) codec(reg,0);
    for (let n = 0; n <= 15; n++) {
        const down = (15-n)*2;
        const stereo = n ? down*257 : 0x8000;
        io(25,n,stereo,stereo,n ? down : 0x8000);
    }
    write(0x1b,1,0);
    write(0x1b,1,2);
    if (!wait(() => !(read(0x1b,1) & 2))) return false;
    const table = io(23);
    if (table < 0) return false;
    write(0x10,4,table);
    write(0x15,1,31);
    write(0x16,2,0x1c);
    write(0x1b,1,1);
    if (!wait(() => read(0x18,2) > 0)) {
        write(0x1b,1,0);
        return false;
    }
    return io(24,0x14,0x18,0x15,0x34) === 0 && io(26,2,4,6) === 0;
}
