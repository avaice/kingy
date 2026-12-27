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
    const source = ["radio", name].map(f=>readFileSync(new URL(f+".js",import.meta.url),"utf8")).join("\n");
    const run = runInNewContext(source + "\n" + name);
    const log = [];
    const result = run({...device,index:7}, (op,index,...args)=>{
        assert.equal(index,7);
        log.push([op,...args]);
        if (op === 0) return args[0] === 12 ? 0 : 0x12ff34;
        return op === 72 ? info : 0;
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
