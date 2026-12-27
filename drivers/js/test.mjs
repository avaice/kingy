import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

function load(file, name) {
    return runInNewContext(readFileSync(new URL(file + ".js", import.meta.url), "utf8") + "\n" + name);
}

const thinkpad = load("thinkpad", "thinkpad");
for (const owner of [0x17aa, 0x1014, 0]) {
    const table = new Map();
    const found = thinkpad({class:0x060100, index:1}, (op, index, ...args) => {
        if (op === 0) return owner;
        if (op === 1) table.set(index, args);
        if (op === 2) { assert.equal(index, 0x30); return 1; }
    });
    assert.equal(found, owner !== 0);
    assert.equal(table.size, owner ? 30 : 0);
    if (found) {
        assert.deepEqual(table.get(0x4e), [14,14,1]);
        assert.deepEqual(table.get(0), [0,14,0]);
        assert.equal(table.has(0x0f), false);
    }
}
const panel = load("intel_panel","intelPanel");
for (const device of [0x2592, 0x2a02]) {
    for (const offset of [0,4096]) {
        const regs = new Map([[0x61180,offset ? 0xc0000000 : 0x80000000],[0x61230,0x80000000],
            [0x60000+offset,1365],[0x6000c+offset,767],[0x6001c+offset,799*65536+599],
            [0x70180+offset,offset ? 0x81000000 : 0x80000000]]);
        const writes = [];
        const modes = [];
        const probe = bytes => panel({vendor:0x8086,device,class:0x030000,index:1}, (op,...args)=>{
            if(op===4) return regs.get(args[0]) ?? 0;
            if(op===7) writes.push(args);
            if(op===8) modes.push(args);
            if(op===9) return bytes;
            return 0;
        });
        assert.equal(probe(4096),true);
        assert.equal(writes.length,0);
        assert.equal(probe(16<<20),true);
        assert.deepEqual(modes,[[1366,768,5504]]);
        assert.equal(writes.at(-1)[0], (device===0x2592 ? 0x70184 : 0x7019c)+offset);
        assert.deepEqual(writes[1], [0x6001c+offset,0xffffffff,1365*65536+767]);
    }
}

function radioProbe(name, device, info) {
    const source = ["radio", "rf", name].map(f=>readFileSync(new URL(f+".js",import.meta.url),"utf8")).join("\n");
    const run = runInNewContext(source + "\n" + name);
    const log = [];
    const result = run({...device,index:7}, (op,index,...args)=>{
        assert.equal(index,7);
        log.push([op,...args]);
        if (op === 0) return args[0] === 12 ? 0 : 0x12ff34;
        if (op===72) return info<0 ? -1 : 0x59;
        if (op===78) return (0x43<<8) | (info>>8===1?0x10:0x30);
        if (op===79) {assert.deepEqual(args,[info>>8,0,1]);return info&255;}
        return 0;
    });
    assert.equal(result, info >= 0);
    return op => log.filter(([n]) => n===op).map(a => a.slice(1));
}
for (const rf of [1,2]) for (const mode of [1,2]) {
    const ops=radioProbe("ath5k",{class:0x020000,vendor:0x168c,device:0x13},rf*256+mode);
    assert.deepEqual(ops(70),[[1,0x120034]]);
    assert.deepEqual(ops(72),[[0xa808]]);
    assert.equal(ops(73).length,rf===1?307:306);
    assert.deepEqual(ops(73)[0],[0x1040,mode===1?0x2ffc1f:0x2ffc0f,0]);
    assert.equal(ops(73).filter(([reg])=>reg%4!==0||reg>=65536).length,0);
    assert.equal(ops(73).filter(a=>a[2]).length,3);
    assert.deepEqual(ops(74),Array.from({length:13},(_,n)=>[n+1,+(n<11),120]));
    assert.equal(ops(77).length,1);
}
assert.deepEqual(radioProbe("ath5k",{class:0x020000,vendor:0x168c,device:0x1014},-1)(77),[]);
const intel = radioProbe("iwlwifi",{class:0x028000,vendor:0x8086,device:0x2723},0);
assert.equal(String.fromCharCode(...intel(71).filter(a=>a[0]).map(a=>a[1])),"iwlwifi-cc-a0-77.ucode");
assert.deepEqual(intel(75),[[0,152,0,1],[0,155,0,0],[2,1,37,0],[5,0,12,0],[4,4,74+75*256,0],[0,119,0,0]]);
assert.deepEqual(intel(76).flat(),[0,1,16,1,0,0,0,0,0,0,0,0]);
assert.equal(intel(74).length,51);
assert.deepEqual([13,14,41,42,50].map(i=>intel(74)[i][0]),[14,36,144,149,181]);

function runStation(transport, action, options={}) {
    const run = load("station","station");
    const driver = transport==="intel" ? load("iwlwifi","intelStation") : load("ath5k","arStation");
    const log = [];
    const op = (code,arg)=>{
        log.push([code,arg]);
        switch (code) {
            case 1: return +(options.joined || false);
            case 40: return +(options.ready || false);
            case 41: return options.versions || 0;
            case 42: return (options.caps || [])[arg] || 0;
            case 46: return +(options.regulatory || false);
            case 3: return options.absent ? 0 : 1;
            case 8: return options.auth?.shift() ?? 1;
            case 9: return options.assoc?.shift() ?? 1;
            case 6: case 10: case 11: return -1;
            default: return 0;
        }
    };
    if (options.failure) assert.throws(()=>run(action,3,op,driver),new RegExp("operation failed "+options.failure+"$"));
    else run(action,3,op,driver);
    return log;
}
for (const name of ["intel","ar"]) {
    assert.deepEqual(runStation(name,2),[[5,0]]);
    runStation(name,1,{absent:true,failure:6});
    runStation(name,1,{auth:[2,1],failure:10});
    runStation(name,1,{assoc:[0,0,0,1],failure:11});
    const steps=runStation(name,1,{auth:[0,0,1],assoc:[0,1]});
    assert.deepEqual(steps.filter(a=>a[0]===8||a[0]===9),[[8,500],[8,500],[8,500],[9,500],[9,500]]);
    assert.deepEqual(steps.at(-1),[13,0]);
    assert.equal(steps.filter(a=>a[0]===3).length,name==="intel"?1:13);
}
assert.deepEqual(runStation("ar",0,{joined:true}),[[1,0]]);
assert.deepEqual(runStation("intel",0,{ready:true}).filter(([op])=>op<52),[[40,0],[3,1940]]);
const startup = runStation("intel",0,{versions:0x03040809,regulatory:true,caps:[2,65536]});
assert.deepEqual(startup.filter(([code])=>[43,48,49,50].includes(code)),[[43,0x41004000],[48,1],[49,0x30418],[50,4]]);
assert.deepEqual(runStation("intel",0).filter(([code])=>[43,48,49,50].includes(code)),[[43,0x400d420a],[49,0x218],[50,0]]);

for (const spi of [false,true]) {
    const name=spi?"macbookSpi":"macbook";
    const code=["hid",spi?"macbook_spi":"macbook"].map(f=>readFileSync(new URL(f+".js",import.meta.url),"utf8")).join("\n");
    const probe=runInNewContext(code+"\n"+name);
    const rows=[],protocol=[];
    let usb;
    const io=(op,i,...words)=>{
        if(op===59)protocol[i]=words;
        if(op===52)usb=[i,...words];
        if(op===0)return 0x106b;
        if(op===(spi?58:54))rows[i]=words;
        return 0;
    };
    const d={vendor:0x8086,device:spi?0x9d29:0x0a2e,class:spi?0x118000:0x030000,index:1};
    assert.equal(probe({...d,device:1},io),false);
    assert.equal(probe(d,io),true);
    if(spi) {
        const bytes=words=>words.flatMap(v=>[v&255,(v>>>8)&255,(v>>>16)&255,v>>>24]);
        assert.deepEqual(bytes(protocol[0]),[208,0,32,16,2,0,0,2,0,0,0,0,0,0,0,0]);
        assert.deepEqual(bytes(protocol[1]),[2,2,82,2,0,0,2,0,2,0,2,1,0,0,0,0]);
        assert.deepEqual(bytes(protocol[2]),[1,6,81,176,0,0,6,0,6,0,176,1,0,0,1,0]);
        assert.deepEqual(bytes(protocol[3]),[1,6,81,176,0,0,6,0,6,0,176,1,0,0,244,1]);
        assert.deepEqual(protocol.slice(4),[[1000,5,10,2],[100,106,2,0xac2768d5],[10,20]]);
    } else {
        assert.deepEqual(usb,[0x05ac,0x0259,0x025b,0x81,0x0300]);
    }
    assert.deepEqual(rows[0],spi?[48,30,1,30]:[30,28,15,255]);
    assert.deepEqual(rows[2],spi?[-5087,5579,11170]:[-4750,5280,10500]);
    assert.deepEqual(rows[3],spi?[-182,6089,6570]:[-150,6730,7600]);
    assert.deepEqual(rows.slice(6).flat(),[168,169,60,172,170,171,64,65,66,127,129,128]);
}

const checkStation=runInNewContext(["station","iwlwifi","test_station"]
    .map(file=>readFileSync(new URL(file+".js",import.meta.url),"utf8")).join("\n")+"\ncheckStation");
assert(checkStation(6,0));
assert(checkStation(36,1));

assert(runInNewContext(["rf","test_rf"]
    .map(file=>readFileSync(new URL(file+".js",import.meta.url),"utf8")).join("\n")+"\ncheckRadioBanks()"));
