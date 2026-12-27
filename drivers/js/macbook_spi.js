// APP000D。SPI コントローラは ACPI の親が指すものだけを使う。
function macbookSpi(d,io) {
    if (d.class !== 0x118000 || d.vendor !== 0x8086 || ![0x9d29,0x9d2a].includes(d.device)) return false;
    const word = s => [...s].reduce((n,c)=>n*256+c.charCodeAt(0),0);
    if (io(55,d.vendor,0x9d29,0x9d2a,word("APP0"),word("00D"))!==0) return false;
    inputReports(io,58,{header:48,stride:30,pressed:1,count:30,x:[-5087,5579,11170],y:[-182,6089,6570]});
    io(56,word("_GPE"),word("SIST"),word("SIEN"),100,50000);
    function row(...values) {
        if (io(59,...values)!==0) throw Error("invalid SPI sequence");
    }
    function request(index,address,kind,bytes,reply=bytes.length,flags=0) {
        const data=[address,bytes.length,kind&255,kind>>>8,flags,0,reply&255,reply>>>8,bytes.length,0,...bytes];
        const word=i=>data[i]|data[i+1]<<8|data[i+2]<<16|data[i+3]<<24;
        row(index,word(0),word(4),word(8),word(12));
    }
    request(0,0xd0,0x1020,[],512,2); // 機器の情報
    request(1,2,0x0252,[2,1]); // 指ごとの情報を要求
    request(2,1,0xb051,[0xb0,1,0,0,1,0]); // 消灯
    request(3,1,0xb051,[0xb0,1,0,0,0xf4,1]); // 点灯
    row(4,1000,5,10,2); // 返事を待つ時間、試行回数、待機時と入力時の読み取り間隔
    row(5,100,106,2,0xac2768d5); // 入力後の猶予、型番と輝度の位置、受理応答
    row(6,10,20); // CS の切り替え間隔（μs）
    for (let i=0;i<=255;i++) io(57,i,i===0?0:32+Math.floor(i*223/255));
    return true;
}
