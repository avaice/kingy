// 移行前のドライバと同じ EEPROM 入力で得た書き込み列の検査値。
function checkRadioBanks() {
    const expected=[1519196926,1682254962,3852759824,703292192,4261774760,4261774760,1610843560,1610843560];
    let fixture=0;
    for(const revision of [0x10,0x30,0x35,0x40]) for(const mode of [1,2]) {
        let sum=0, channels=0;
        radioBanks((op,index,a,b,c,d)=>{
            if(op===81) return [3,5,1,7,21,1,3][a];
            if(op===82) {
                if(a<0x9800 || a>=0xa000 || a%4) throw Error("invalid register");
                sum=(sum*31+a+b)>>>0;
            }
            if(op===83) {
                if(a!==++channels || !d || !c) throw Error("invalid tuning");
            }
            return 0;
        },0,mode,revision===0x10,revision,0x43);
        if(sum!==expected[fixture++] || channels!==13) throw Error("calibration "+revision+"/"+mode);
    }
    return true;
}
