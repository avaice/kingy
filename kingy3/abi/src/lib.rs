//! カーネルとユーザープログラムの間の決まり
//!
//! レジスタ: eax = 操作 | ハンドル << 8 | 渡すハンドル << 16、ebx・esi・edi・ebp = 引数。
//! 戻り値: eax = 結果 | 受け取ったハンドル << 16、ebx・esi・edi = メッセージ、ebp = バッジ。
//! カーネルはユーザーのメモリを読み書きしない。大きいデータは共有メモリで渡す。
#![no_std]

mod mem;

/// カーネルの入口。これで全部
pub mod op {
    /// メッセージを送り、返事を待つ
    pub const CALL: u32 = 0;
    /// 前の呼び出しに返事をして、次のメッセージか通知を待つ
    pub const REPLY_RECV: u32 = 1;
    /// 待たずに通知を送る。割り込みのハンドルなら、次の割り込みを受け付ける
    pub const NOTIFY: u32 = 2;
    /// 権利を減らしたハンドルを作る
    pub const DERIVE: u32 = 3;
    /// ハンドルから作られたもの、渡したものをすべて取り上げる
    pub const REVOKE: u32 = 4;
    /// ハンドルを捨てる。そこから渡したものも取り上げる
    pub const CLOSE: u32 = 5;
    /// メモリ、I/O ポート、割り込みを、呼んだプロセスで使えるようにする
    pub const ATTACH: u32 = 6;
    /// 共有メモリかエンドポイントを作る
    pub const CREATE: u32 = 7;
    /// プロセスを作る
    pub const SPAWN: u32 = 8;
    /// 終わる
    pub const EXIT: u32 = 9;
}

pub mod right {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const SEND: u32 = 4;
    pub const RECV: u32 = 8;
    pub const NOTIFY: u32 = 16;
    pub const ALL: u32 = 31;
}

pub mod status {
    pub const OK: u32 = 0;
    /// REPLY_RECV が返したのは通知。ebp に通知のビット
    pub const NOTIFIED: u32 = 1;
    /// ハンドルがない、または取り上げられた
    pub const BAD_HANDLE: u32 = 2;
    /// ハンドルに必要な権利がない
    pub const DENIED: u32 = 3;
    pub const INVALID: u32 = 4;
    /// 資源が足りない
    pub const FULL: u32 = 5;
    /// 返事をするはずの相手が終わった
    pub const PEER_DIED: u32 = 6;
}

/// CREATE で作るもの（ebx）
pub const REGION: u32 = 0;
pub const ENDPOINT: u32 = 1;

/// 最初のプロセスが受け取るハンドル
pub mod boot {
    pub const MEMORY: u32 = 1;
    pub const PORTS: u32 = 2;
    pub const IRQS: u32 = 3;
    pub const PROGRAMS: u32 = 4;
    /// 機器が使う番地（0xC000_0000 から）
    pub const DEVICES: u32 = 5;
}

pub const PAGE: u32 = 4096;
/// ユーザーが使える番地
pub const USER_START: u32 = 0x4000_0000;
pub const USER_END: u32 = 0xC000_0000;
