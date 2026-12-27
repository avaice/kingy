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
