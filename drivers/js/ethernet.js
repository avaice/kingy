// 記述子とデータ領域はキュー単位で確保する。JS に物理アドレスを渡さない。
function dmaRing(io,op,low,high,length,head,tail) {
    const count=io(op,low,high,length);
    if(count<=0) throw Error("cannot create DMA ring");
    io(32,head,0);
    io(32,tail,0);
    return count;
}

function linkedFrames(io, {control, status, transmit, receive, counters}) {
    const rows=[control,status,transmit,receive,counters];
    for(let i=0;i<rows.length;i++){
        if(io(80,i,...rows[i])!==0) throw Error("invalid frame configuration "+i);
    }
}
