// APP000D。SPI コントローラは ACPI の親が指すものだけを使う。
function macbookSpi(d,io) {
    if (d.class !== 0x118000 || d.vendor !== 0x8086 || ![0x9d29,0x9d2a].includes(d.device)) return false;
    const word = s => [...s].reduce((n,c)=>n*256+c.charCodeAt(0),0);
    if (io(55,d.vendor,0x9d29,0x9d2a,word("APP0"),word("00D"))!==0) return false;
    inputReports(io,58,{header:48,stride:30,pressed:1,count:30,x:[-5087,5579,11170],y:[-182,6089,6570]});
    io(56,word("_GPE"),word("SIST"),word("SIEN"),100,50000);
    for (let i=0;i<=255;i++) io(57,i,i===0?0:32+Math.floor(i*223/255));
    return true;
}
