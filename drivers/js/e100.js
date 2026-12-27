// Intel PRO/100。EEPROM のアドレス長は最初の応答で求める。
function e100(device, io) {
    if (device.class !== 0x020000 || device.vendor !== 0x8086 ||
        ![0x1029,0x1030,0x1209,0x1229,0x2449,0x2459,0x245d,
          0x1031,0x1032,0x1033,0x1034,0x1035,0x1036,0x1037,0x1038,
          0x1039,0x103a,0x103b,0x103c,0x103d,0x103e].includes(device.device)) return false;
    if (io(40,device.index)!==0) return false;
    linkedFrames(io,{
        control:[0x10,0x20,0x70,1], // CU 開始、再開、統計リセット、RU 開始
        status:[0x8000,0x2000,4,4], // 完了、成功、受信可能、リンク
        transmit:[0x8000,0xe0,4,0x4000], // 1 ブロック、しきい値、送信、停止
        receive:[0x8000,0x3fff,1,0], // 末尾、長さ、PHY の状態レジスタ
        counters:[0,9,16,0xa007] // TX、RX、完了印の検索開始、完了印
    });
    const read = reg => io(41,reg);
    const write = (reg,value,width=1) => io(42,reg,value,width);
    for (const reset of [2,0]) {
        write(8,reset,4);
        io(49,20);
        read(0);
    }
    write(3,1);
    const set = lines => {write(14,lines);read(14);io(49,4);};
    let bits = 8;
    function eeprom(word) {
        const request = ((6<<bits)|word)<<16;
        let data = 0;
        set(3);
        for (let bit=31;bit>=0;bit--) {
            const line = (request>>>bit)&1 ? 6 : 2;
            set(line);
            set(line|1);
            const out = (read(14)>>>3)&1;
            if (!out && bit>16) {
                bits-=bit-16;
                if (bits<1) {set(0);return -1;}
                bit=17;
            }
            data = ((data<<1)|out)&65535;
        }
        set(0);
        return data;
    }
    if (eeprom(0)<0) return false;
    const words=[eeprom(0),eeprom(1),eeprom(2)];
    if (words.includes(-1) || words[0]&1 || words.every(n=>n===0)) return false;
    const phyRead = (id,reg) => io(43,(2<<26) | (id<<21) | (reg<<16));
    let phy=-1;
    for (let i=0;i<32;i++) {
        const id=i<2 ? 1-i : i;
        const control=phyRead(id,0),status=phyRead(id,1);
        if (control!==65535 && (control || status)) {phy=id;break;}
    }
    if (phy<0) return false;
    const control=phyRead(phy,0);
    if (!(control&0x1000) || control&0xc00) io(43,(1<<26) | (phy<<21) | 0x1200);
    const config=[22,8,0,0,0,0,0x32,7,1,0,0x2e,0,0x60,0,0xf2,0x48,0,0x40,0xf2,0x86,0x3f,5];
    config.forEach((value,i)=>io(44,i,value));
    return io(45,phy,words[0] | (words[1]<<16),words[2])===0 &&
        io(46,0x60,0)===0 && io(46,6,0)===0 && io(46,0x40,1)===0 &&
        io(47,2,0)===0 && io(47,1,1)===0 && io(48)===0;
}
