// 内蔵画面の PWM。Kaby Lake は常に PCH 側を使い、入力は SPI 側で登録する。
function macbook(d, io) {
    if (d.class !== 0x030000 || d.vendor !== 0x8086 ||
        ![0x0a2e,0x591e].includes(d.device) || (io(0,d.index,0x2c)&65535) !== 0x106b) return false;
    const kaby = d.device === 0x591e;
    if (io(50,d.index,0xc9000,0xc8250,0x48250,+kaby)!==0) return false;
    if (!kaby) {
        // SMC の LKSB、USB キーボードとトラックパッド
        io(51,0x4c4b5342,255);
        io(52,0x05ac,0x0259,0x025b,0x81,0x0300);
        io(53,20,300,1000,8,1);
        inputReports(io,54,{header:30,stride:28,pressed:15,x:[-4750,5280,10500],y:[-150,6730,7600]});
    }
    return true;
}
