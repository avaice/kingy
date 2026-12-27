// Intel のギガビット有線 LAN。PHY とリセット方法は世代ごとに異なる。
function e1000(device, io) {
    if (device.class !== 0x020000 || device.vendor !== 0x8086) return false;
    const models = new Map([
        [0x100E, ["Pci", "Intel 82540EM"]],
        [0x1015, ["Pci", "Intel 82540EM"]],
        [0x1016, ["Pci", "Intel 82540EP"]],
        [0x1017, ["Pci", "Intel 82540EP"]],
        [0x101E, ["Pci", "Intel 82540EP"]],
        [0x1013, ["Igp", "Intel 82541EI"]],
        [0x1018, ["Igp", "Intel 82541EI"]],
        [0x1014, ["Igp", "Intel 82541ER"]],
        [0x1078, ["Igp2", "Intel 82541ER"]],
        [0x1076, ["Igp2", "Intel 82541GI"]],
        [0x1077, ["Igp2", "Intel 82541GI"]],
        [0x107C, ["Igp2", "Intel 82541GI"]],
        [0x10D3, ["E", "Intel 82574L"]],
        [0x1049, ["Ich8", "Intel 82566MM"]],
        [0x104A, ["Ich8", "Intel 82566DM"]],
    ]);
    if (!models.has(device.device)) return false;
    const [kind, name] = models.get(device.device);
    const ich = kind === "Ich8", igp = kind === "Igp" || kind === "Igp2";
    const CTRL = 0x0000;
    const STATUS = 0x0008;
    const CTRL_EXT = 0x0018;
    const KMRNCTRLSTA = 0x0034;
    const ICR = 0x00C0;
    const IMC = 0x00D8;
    const EXTCNF_CTRL = 0x0F00;
    const RCTL = 0x0100;
    const TCTL = 0x0400;
    const TIPG = 0x0410;
    const PBA = 0x1000;
    const PBS = 0x1008;
    const KABGTXD = 0x3004;
    const RDBAL = 0x2800;
    const RDBAH = 0x2804;
    const RDLEN = 0x2808;
    const RDH = 0x2810;
    const RDT = 0x2818;
    const RXDCTL = 0x2828;
    const TDBAL = 0x3800;
    const TDBAH = 0x3804;
    const TDLEN = 0x3808;
    const TDH = 0x3810;
    const TDT = 0x3818;
    const TXDCTL = 0x3828;
    const TARC = 0x3840;
    const GPRC = 0x4074;
    const GPTC = 0x4080;
    const RFCTL = 0x5008;
    const MTA = 0x5200;
    const RAL = 0x5400;
    const RAH = 0x5404;
    const GCR = 0x5B00;
    const MDIC = 0x0020;
    const MANC = 0x5820, LEDCTL = 0xe00, EERD = 0x14;
    if (io(30,device.index) !== 0) return false;
    const read = reg => io(31,reg);
    const write = (reg,value) => io(32,reg,value);
    const pause = us => {
        while (us > 0) { io(39,Math.min(1000,us)); us -= 1000; }
    };
    const wait = (test,n,us) => {
        for (let i=0; i<n; i++) {
            if (test()) return true;
            pause(us);
        }
        return false;
    };
    function acquire() {
        wait(() => !(read(EXTCNF_CTRL) & 32),100,1000);
        write(EXTCNF_CTRL,read(EXTCNF_CTRL) | 32);
        return wait(() => read(EXTCNF_CTRL) & 32,1000,1000);
    }
    function reset() {
        if (ich) { write(TCTL,8); read(STATUS); }
        pause(10000);
        if (ich) {
            write(PBA,8); write(PBS,16);
            acquire();
            write(CTRL,read(CTRL) | (1<<26));
        } else {
            const ctrl=read(CTRL);
            if (kind==="Igp") { write(CTRL,ctrl | (1<<31)); read(STATUS); pause(5000); }
            io(33,CTRL,ctrl | (1<<26));
        }
        pause(20000);
        wait(() => !(read(CTRL) & (1<<26)),100,1000);
        if (!ich) write(MANC,read(MANC) & ~(1<<13));
        write(IMC,0xffffffff); read(ICR);
        if (ich) write(KABGTXD,read(KABGTXD) | 0x50000);
    }
    function initIch() {
        write(CTRL_EXT,read(CTRL_EXT) | (1<<28) | (1<<22) | (1<<17));
        write(GCR,read(GCR) | 63);
        write(RFCTL,(read(RFCTL) & ~0x8000) | 0x300c0);
        if (acquire()) {
            const kmrn = value => { write(KMRNCTRLSTA,value); read(STATUS); pause(2); };
            kmrn(0x4ffff);
            kmrn(0x290000);
            kmrn(0x90000 | (read(KMRNCTRLSTA)&65535) | 63);
            write(EXTCNF_CTRL,read(EXTCNF_CTRL) & ~32);
        }
        write(TARC,read(TARC) | 0x3d800000);
        const tarc=read(TARC+256) | 0x45000000;
        write(TARC+256,read(TCTL) & (1<<28) ? tarc & ~(1<<28) : tarc | (1<<28));
        write(TXDCTL,(read(TXDCTL) & ~0x3f003f) | 0x141001f);
        write(TXDCTL+256,(read(TXDCTL+256) & ~0x3f0000) | 0x1410000);
        write(RXDCTL,read(RXDCTL) & ~0x3f0000);
    }
    function mdic(reg,data) {
        const op=data===undefined ? 2<<26 : (1<<26) | (data&65535);
        write(MDIC,op | ((reg&31)<<16) | (1<<21));
        for (let i=0;i<2000;i++) {
            pause(50);
            const value=read(MDIC);
            if (value & (1<<28)) return value & (1<<30) ? -1 : value & 65535;
        }
        return -1;
    }
    function initIgp() {
        function phy(reg,value) {
            if (reg>15) mdic(31,reg);
            return mdic(reg,value)&65535;
        }
        const ctrl=read(CTRL);
        write(CTRL,ctrl | (1<<31)); read(STATUS); pause(10000);
        write(CTRL,ctrl & ~(1<<31)); read(STATUS); pause(20000);
        const saved=phy(0x2f5b);
        phy(0x2f5b,3); pause(20000);
        phy(0,0x140); pause(5000);
        if (kind==="Igp") {
            for (const [reg,value] of [[0x1f95,1],[0x1f71,0xbd21],[0x1f79,24],[0x1f30,0x1600],
                [0x1f31,20],[0x1f32,0x161c],[0x1f94,3],[0x1f96,63],[0x2010,8]]) phy(reg,value);
        } else phy(0x1f73,0x99);
        phy(0,0x3300); pause(20000);
        phy(0x2f5b,saved); pause(15000);
        if (kind==="Igp2") phy(20,phy(20)&~16);
        phy(18,(phy(18)&~0x3000) | (kind==="Igp2" ? 0x1000 : 0));
        write(LEDCTL,(read(LEDCTL)&0xfffff0ff) | 0x07000300);
    }
    write(IMC,0xffffffff); read(ICR);
    write(RCTL,0); write(TCTL,0); read(STATUS);
    const low=read(RAL), high=read(RAH);
    if (kind!=="E") reset();
    if (!(read(RAH)&0x80000000) && high&0x80000000) {
        write(RAL,low); write(RAH,high);
    }
    if (ich) initIch();
    write(CTRL,(read(CTRL) | (ich ? 64 : 96)) & ~0xc0001888);
    if (igp) initIgp();
    if (!ich && kind!=="E") {
        const ctrl=mdic(0);
        if (ctrl<0) return false;
        if (ctrl&0xc00 || !(ctrl&0x1000)) mdic(0,(ctrl&~0xc00) | 0x1200);
    }
    if (!(read(RAH)&0x80000000) && !ich) {
        const words=[];
        for (let i=0;i<3;i++) {
            write(EERD,(i<<(igp ? 2 : 8)) | 1);
            if (!wait(()=>read(EERD)&(igp ? 2 : 16),1000,10)) return false;
            words.push(read(EERD)>>>16);
        }
        write(RAL,words[0] | (words[1]<<16));
        write(RAH,words[2] | 0x80000000);
    }
    const lo=read(RAL), hi=read(RAH);
    if (!(hi&0x80000000) || (lo&1) || (!lo && !(hi&65535))) return false;
    for (let i=0;i<(ich?32:128);i++) write(MTA+4*i,0);
    const rx=io(34), tx=io(35);
    if (rx<0 || tx<0) return false;
    write(RDBAL,rx); write(RDBAH,Math.floor(rx/4294967296));
    write(RDLEN,256*16); write(RDH,0); write(RDT,0);
    write(TDBAL,tx); write(TDBAH,Math.floor(tx/4294967296));
    write(TDLEN,32*16); write(TDH,0); write(TDT,0);
    write(TIPG,(ich?8:10) | (8<<10) | (6<<20)); read(STATUS);
    if (io(36,RDT,TDT,STATUS,2)!==0) return false;
    write(RCTL,0x04008002); write(RDT,255);
    write(TCTL,ich ? (read(TCTL)&~0x3ffff0) | 0x103f0fa : 0x400fa);
    read(STATUS);
    for (let i=0;i<name.length;i++) io(37,i,name.charCodeAt(i));
    return io(38,GPRC,GPTC,lo,hi)===0;
}
