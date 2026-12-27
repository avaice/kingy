// 受信データは FCS を除いた 802.11 管理フレーム。
const wifi = {
    devices: devices.filter(d => d.class === 0x028000),
    beacon(frame) {
        if (!(frame instanceof Uint8Array) || frame.length < 36 ||
            (frame[0] !== 0x80 && frame[0] !== 0x50) || (frame[1] & 0xc3)) {
            throw TypeError("expected beacon or probe response");
        }
        const bssid = Array.from(frame.subarray(16, 22), n => n.toString(16).padStart(2, "0")).join(":");
        let ssid = null, channel = null, rsn = false;
        for (let i = 36; i < frame.length;) {
            if (i + 2 > frame.length) throw RangeError("truncated element header");
            const tag = frame[i++], len = frame[i++];
            if (i + len > frame.length) throw RangeError("truncated element");
            if (tag === 0) {
                if (ssid !== null || len > 32) throw RangeError("invalid SSID");
                ssid = Array.from(frame.subarray(i, i + len));
            } else if (tag === 3) {
                if (len !== 1) throw RangeError("invalid DS parameter");
                channel = frame[i];
            } else if (tag === 48) {
                rsn = true;
            }
            i += len;
        }
        return { bssid, ssid, channel, rsn, privacy: Boolean(frame[34] & 16) };
    }
};
