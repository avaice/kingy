// ドライバが返す値。機器のアドレス、メモリ、関数は引き渡さない。
function curve(kind, device, fn) {
    const values = [];
    for (let i = 0; i <= 16; i++) values.push(Math.round(fn(i / 16) * 1000));
    return [kind, device.vendor, device.device, ...values];
}
const audio = {gain: (device, fn) => curve(2, device, fn)};
display.backlight = (device, fn) => curve(3, device, fn);
wifi.scan = (device, dwellMs, timeoutMs, retries) =>
    [4, device.vendor, device.device, dwellMs, timeoutMs, retries];
const hid = {
    mouse(vendor, product, iface, reportId, fields) {
        const result = [1, vendor, product, iface, reportId];
        for (const key of ["x","y","wheel","left","right","middle"]) {
            const pair = fields[key] || [0,0];
            result.push(pair[0], pair[1]);
        }
        return result;
    }
};

// レポートごとの処理は、登録時とは別の VM で起動する。デバイスの寿命の間、状態を保持する。
let onPointer;
hid.pointer = (vendor, product, iface, reportId, decode) => {
    if (typeof decode !== "function") throw TypeError("expected a report decoder");
    onPointer = bytes => {
        const result = decode(new Uint8Array(bytes));
        if (result == null) return "null";
        return JSON.stringify([result.buttons, result.dx, result.dy, result.wheel ?? 0]);
    };
    return [5,vendor,product,iface,reportId,1];
};
hid.decode = report => JSON.parse(onPointer(report));
