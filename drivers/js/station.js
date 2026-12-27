// 起動後の無線制御。PSK と鍵は 802.11 の共通処理に残す。
function station(action, retries, io, transport) {
    function step(op, arg = 0, ...words) {
        const result = io(op, arg, ...words);
        if (result < 0) throw Error("radio operation failed " + op);
        return result;
    }
    if (action === 0) {
        if (transport.offChannel || !step(1)) {
            transport.power(step); // 電源とファームウェア
            transport.search(step); // 周辺の一覧
            if (!transport.offChannel) step(4);
        }
        return;
    }
    step(5); // 以前の接続を解放
    if (action === 2) return;
    transport.power(step);
    if (!transport.search(step) && !transport.search(step)) {
        step(6); // NotFound
        return;
    }
    step(7); // 802.11 セッションの準備
    transport.prepare(step);
    for (const operation of [8, 9]) {
        for (let n = 0; n < retries; n++) {
            const reply = step(operation, 500);
            if (reply === 1) break;
            if (reply === 2 || n + 1 === retries) {
                step(operation === 8 ? 10 : 11);
                return;
            }
        }
    }
    transport.associated(step);
    step(12, 5000); // 暗号化が必要なら鍵交換を待つ
    transport.connected(step);
    step(13);
}
