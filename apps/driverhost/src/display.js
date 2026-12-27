const display = {
    devices: devices.filter(d => d.class >>> 16 === 3),
    // 基本ブロックの詳細タイミング。拡張ブロックのモードは含めない。
    timings(edid) {
        if (!(edid instanceof Uint8Array) || edid.length < 128 ||
            ![0,255,255,255,255,255,255,0].every((v, i) => v === edid[i]) ||
            (edid.subarray(0, 128).reduce((sum, v) => sum + v, 0) & 255)) {
            throw TypeError("invalid EDID base block");
        }
        const modes = [];
        for (let i = 54; i < 126; i += 18) {
            const clockHz = (edid[i] | edid[i+1] << 8) * 10000;
            if (!clockHz) continue;
            const width = edid[i+2] | (edid[i+4] & 240) << 4;
            const lines = edid[i+5] | (edid[i+7] & 240) << 4;
            const hBlank = edid[i+3] | (edid[i+4] & 15) << 8;
            const vBlank = edid[i+6] | (edid[i+7] & 15) << 8;
            if (!width || !lines || !hBlank || !vBlank) throw RangeError("invalid timing");
            const interlaced = Boolean(edid[i+17] & 128);
            const height = interlaced ? lines * 2 : lines;
            const frameHz = clockHz / ((width + hBlank) * (interlaced ? (lines + vBlank) * 2 + 1 : lines + vBlank));
            modes.push({width, height, clockHz, frameHz, interlaced});
        }
        return modes;
    }
};
