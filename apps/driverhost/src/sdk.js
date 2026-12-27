// 記録したレジスタの読み出し値を順に返し、読み書きが記録と一致するか検査する。
function replay(trace, run) {
    let index = 0;
    function access(op, offset, value) {
        const step = trace[index];
        if (!Number.isSafeInteger(offset) || offset < 0 || offset % 4 ||
            !Array.isArray(step) || step[0] !== op || step[1] !== offset ||
            !Number.isInteger(step[2]) || step[2] < 0 || step[2] > 0xffffffff ||
            (op === "write" && step[2] !== value)) {
            throw Error("unexpected " + op + " at step " + index + " offset " + offset);
        }
        index++;
        return step[2];
    }
    const result = run({
        read32: offset => access("read", offset),
        write32: (offset, value) => { access("write", offset, value); }
    });
    if (index !== trace.length) throw Error("missing access at step " + index);
    return result;
}
