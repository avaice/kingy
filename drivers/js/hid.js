// 位置はバイト単位。座標は符号付き 16 bit のリトルエンディアン。
function inputReports(io, op, pad) {
    const rows = [
        [0, pad.header, pad.stride, pad.pressed, pad.count ?? 255],
        [1, 2, 4, 16, 2], // X、Y、接触径、直径の倍率
        [2, ...pad.x],
        [3, ...pad.y],
        [4, 0x00ff0003, 0xff000003, 0xff010003], // Fn の HID Usage
        [5, 8, 24, 72, 8], // SPI キーボードの修飾キー、キー、Fn のビット位置と長さ
    ];
    const functions = [0xa8,0xa9,0x3c,0xac,0xaa,0xab,0x40,0x41,0x42,0x7f,0x81,0x80];
    for (let i=0;i<12;i+=4) rows.push([6+i/4,...functions.slice(i,i+4)]);
    for (const row of rows) if (io(op,...row)!==0) throw Error("invalid HID layout");
}
