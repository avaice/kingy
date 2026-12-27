function iwlwifi(device, io) {
    if (device.class !== 0x028000 || device.vendor !== 0x8086 || device.device !== 0x2723) return false;
    const radio = openRadio(device, io, 2);
    if (!radio) return false;
    radio.firmware("iwlwifi-cc-a0-77.ucode");
    // MCC_UPDATE のチャンネル表と同じ順。実行時には許可されたものだけを使う。
    for (let ch = 1; ch <= 14; ch++) radio.channel(ch);
    for (let ch = 36; ch <= 144; ch += 4) radio.channel(ch);
    for (let ch = 149; ch <= 181; ch += 4) radio.channel(ch);
    // NVM の読み出し後に送る。最後の配列は必要なファームウェア機能のビット番号。
    radio.command(0, 0x98, [0], [], true); // TX_ANT_CONFIGURATION
    radio.command(0, 0x9b, [1, 16]);       // BT_CONFIG
    radio.command(2, 1, [1, 0], [37]);     // SOC_CONFIGURATION
    radio.command(5, 0, [0], [12]);        // DQA_ENABLE
    radio.command(4, 4, [0,0,0,0,0], [74, 75]); // TEMP_REPORTING_THRESHOLDS
    radio.command(0, 0x77, [0]);           // POWER_TABLE
    return radio.commit("Intel Wi-Fi 6 AX200");
}

const intelStation = {
    offChannel: true,
    power(step) {
        if (step(40)) return;
        step(2);
        const versions = step(41);
        const cap = n => !!(step(42, n >>> 5) & (1 << (n & 31)));
        // TX_CMD 8 以前は CCK と OFDM の指定が異なる。
        step(43, (versions & 255) > 8 ? 0x41004000 : 0x400d420a);
        step(44); // INIT_EXTENDED_CFG
        step(45); // NVM_ACCESS_COMPLETE
        const regulatory = step(46) && cap(1);
        step(47); // 起動時に登録したファームウェア命令
        let offset = versions & (1 << 24) ? 28 : 24;
        let stride = offset === 28 ? 4 : 2;
        if (regulatory) {
            step(48, +!!((versions & (1 << 25)) || cap(29)));
            offset = ((versions >>> 8) & 255) >= 8 ? 24 : cap(89) ? 20 : 16;
            stride = 4;
        }
        step(49, offset | stride << 8 | regulatory << 16 | cap(48) << 17);
        step(50, (versions >>> 16) & 255);
    },
    search: intelScan,
    prepare(step) {
        const c=linkCommands(step);
        c.mac(true);
        c.send(21,60); // ビーコンをすべて受け取る
        c.link(true,false,0);
        c.phy();
        c.send(24,32,[4,0x1406]); // 受信チェーン A と B
        c.link(false,true,0);
        c.link(false,true,1|2|8); // active, rates, QoS
        c.sta(0);
        step(28); // 管理用とデータ用の DMA キュー
        step(29);
    },
    associated(step) {
        const c=linkCommands(step);
        c.sta(c.aid);
        c.mac(false);
        c.link(false,true,16);
        c.send(33,12,[0,0x01000001],[4,c.bssid]);
        c.send(34,40,[6,25]); // 25秒ごとにキープアライブ
    },
    connected(step) {
        const c=linkCommands(step);
        c.send(35,28,[6,c.chains],[10,c.channel<=14?0xfff:0xff0]);
    }
};

// ファームウェア命令をリトルエンディアンで作る。DMA と鍵を扱う命令は送れない。
function linkCommands(step) {
    const info=step(51,0), channel=info&255, chains=(info>>>8)&255;
    const aid=step(51,1);
    function bytes(i) {
        const v=step(51,i);
        return [v&255,(v>>>8)&255,(v>>>16)&255,v>>>24];
    }
    const address=i=>bytes(i).concat(bytes(i+1).slice(0,2));
    const local=address(2), bssid=address(4);
    function send(op,size,...fields) {
        const data=new Uint8Array(Math.ceil(size/16)*16);
        for(const [at,value] of fields) {
            if(typeof value==="number") {
                for(let j=0;j<4;j++) data[at+j]=value>>>(8*j);
            } else data.set(value,at);
        }
        return submitCommand(step,op,size,data);
    }
    function mac(add) {
        send(add?20:31,52,[4,add?1:2],[8,5],[12,local],[20,add?12:4],
            [36,+!add],[40,add?0:aid]);
    }
    function sta(id) {
        send(id?30:27,96,[8,bssid],[16,bssid],[28,id]);
    }
    function phy() {
        const band=+(channel<=14);
        if(info&65536) send(23,32,[4,1],[8,channel],[12,band]);
        else send(23,32,[4,1],[8,band|(channel<<8)]);
    }
    function link(add,phy,mask) {
        const fields=[[0,add?1:2],[12,phy?0:-1],[16,local],[24,mask],[28,+!!mask]];
        if(mask) {
            const timing=step(51,6), interval=timing&65535;
            const rates=bytes(7).concat(bytes(8),bytes(9));
            function basic(list,mandatory) {
                let bits=0;
                for(const rate of rates) {
                    const i=list.indexOf(rate);
                    if(i>=0) bits|=1<<i;
                }
                const lowest=bits&-bits;
                return bits|(mandatory&((lowest||256)-1));
            }
            fields.push([36,basic([2,4,11,22],channel<=14?15:0)],
                [40,basic([12,18,24,36,48,72,96,108],21)],
                [44,(info>>>17)&1],[48,(info>>>18)&1],
                [136,interval],[140,interval*Math.max(1,(timing>>>16)&255)]);
            // BK、BE、VI、VO の順に競合窓、待ち時間、送信機会を指定。
            const qos=[[15,1023,7,0],[15,1023,3,0],[7,15,2,94],[3,7,2,47]];
            for(let i=0;i<4;i++) {
                const [min,max,aifs,txop]=qos[i];
                fields.push([60+i*8,min|max<<16],[64+i*8,aifs|(2<<i)<<8|txop<<21]);
            }
        }
        send(add?22:!mask?25:mask===16?32:26,208,...fields);
    }
    return {mac,sta,phy,link,send,aid,bssid,channel,chains};
}

function submitCommand(step,op,size,data) {
    const word=i=>data[i]|data[i+1]<<8|data[i+2]<<16|data[i+3]<<24;
    for(let i=0;i<size;i+=16) {
        const a=word(i),b=word(i+4),c=word(i+8),d=word(i+12);
        if(a||b||c||d) step(52,i,a,b,c,d);
    }
    return step(op,size);
}

// SCAN_REQ_UMAC v15。許可されたチャンネルだけを順に使う。
// MAC アドレスと非公開 SSID は送信直前にホスト側で補う。
function intelScan(step) {
    const channels=[];
    for(let i=0;i<51;i+=4) {
        const word=step(53,i);
        for(let j=0;j<4;j++) {
            const ch=(word>>>(j*8))&255;
            if(!ch) break;
            channels.push(ch);
        }
        if(channels.length<i+4) break;
    }
    const data=new Uint8Array(1952);
    data[0]=1;
    data[4]=6;
    data[8]=0x82;
    data.set([10,10,2,8,10,0,44,1],12);
    data[36]=6;
    data.set([110,110],40);
    data.set([0x20,channels.length,10,2],44);
    for(let i=0;i<channels.length;i++) {
        const at=48+i*8;
        data[at]=1;
        data.set([channels[i],+(channels[i]<=14),1],at+4);
    }
    data[586]=1;
    const rates2=[1,8,0x82,0x84,0x8b,0x96,12,18,24,36,50,4,48,72,96,108];
    const rates5=[1,8,0x8c,18,0x98,36,0xb0,72,96,108];
    const start=616;
    data.set([0,0,26,0,26,0,16,0,42,0,10,0,52,0,0,0,52],596);
    data[start]=0x40;
    for(let i=0;i<6;i++) data[start+4+i]=data[start+16+i]=255;
    data.set(rates2,start+26);
    data.set(rates5,start+42);
    return submitCommand(step,3,1940,data);
}
