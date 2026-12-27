// 実際の VM でも同じ入力でコマンドと順序を確かめる。
function checkStation(channel, wide) {
    const info=[channel|3<<8|wide<<16|3<<17,42,0x44332211,0x6655,0x11223344,0x5566,
        100|3<<16,0x3024180b,0,0];
    const messages=[];
    let packet=new Uint8Array(1952);
    function io(op,arg,...words) {
        if(op===53) return arg===0?0x240e0601:arg===4?149:0;
        if(op===3) {
            if(arg!==1940 || packet[45]!==5 || packet[52]!==1 || packet[53]!==1 ||
               packet[76]!==36 || packet[77]!==0 || packet[84]!==149 || packet[616]!==64 ||
               packet[642]!==1 || packet[644]!==130 || packet[660]!==140) throw Error("scan");
            packet.fill(0);
        }
        if(op===51) return info[arg];
        if(op===52) {
            for(let i=0;i<16;i++) packet[arg+i]=words[i>>>2]>>>((i&3)*8);
        }
        if(op>=20 && op<=35) {
            messages.push([op,packet]);
            packet=new Uint8Array(208);
        }
        return +(op===3 || op===8 || op===9 || op===40);
    }
    station(1,3,io,intelStation);
    if(messages.length!==16) throw Error("missing commands");
    for(let i=0;i<16;i++) if(messages[i][0]!==20+i) throw Error("command order");
    function expect(op,offset,...values) {
        const buf=messages[op-20][1];
        for(let i=0;i<values.length;i++) {
            if(buf[offset+i]!==values[i]) throw Error("command "+op+" byte "+(offset+i));
        }
    }
    expect(20,12,17,34,51,68,85,102);
    expect(22,12,255,255,255,255);
    const band=+(channel<=14);
    if(wide) expect(23,8,channel,0,0,0,band);
    else expect(23,8,band,channel,0);
    expect(26,36,band?7:4,0,0,0,29,0,0,0,1,0,0,0,1);
    expect(26,76,7,0,15,0,2,8,192,11);
    expect(27,8,68,51,34,17,102,85);
    expect(30,28,42);
    expect(31,40,42);
    expect(32,136,100,0,0,0,44,1);
    expect(33,0,1,0,0,1,68,51,34,17,102,85);
    expect(34,6,25);
    expect(35,10,band?255:240,15);
    return true;
}
