use crate::{gdt, language, memory, paging};

pub const APP_SIZE: usize = 0x100_0000;                 // アプリの大きさの上限 16MB（crates/sdk/app.ld と同じにする）
const STACK_BOTTOM: usize = paging::USER_BASE + APP_SIZE + memory::PAGE_SIZE; // 間を開けると、スタックオーバーフローした時にページフォルトにできる
const STACK_SIZE: usize = 0x10_0000;                    // スタックの大きさ（1MB。ブラウザの JS は入れ子が深い）
pub const STACK_TOP: usize = STACK_BOTTOM + STACK_SIZE;

// アプリのヒープ（malloc で使う場所）。grow システムコールで、後ろに少しずつページを足していく
#[cfg(target_arch = "x86")]
pub const HEAP_BASE: usize = paging::USER_BASE + 0x2000_0000;
#[cfg(target_arch = "x86_64")]
pub const HEAP_BASE: usize = paging::USER_BASE + 0x4000_0000; // アプリの先頭から 1GB 先
const HEAP_MAX: usize = 0x1000_0000;                           // 256MB まで
// アプリが同時に持てるメモリ（ヒープ + RESERVE の中でさわったページ）。予約しただけの番地は数えない
#[cfg(target_arch = "x86")]
pub const RESIDENT_MAX: usize = 0x1000_0000;
#[cfg(target_arch = "x86_64")]
pub const RESIDENT_MAX: usize = 384 * 1024 * 1024; // VARM はタイトルのデータを残して病院マップを読むと 300 MiB ほど使う

// コネクタに渡すリクエストを置く場所
#[cfg(target_arch = "x86")]
pub const REQUEST_BASE: usize = paging::USER_BASE + 0x0200_0000;
#[cfg(target_arch = "x86_64")]
pub const REQUEST_BASE: usize = paging::USER_BASE + 0x2000_0000;
pub const REQUEST_MAX: usize = 0x10_0000; // 1MB まで

// アプリが直接描く画面のバッファを写す場所（process::surface）
#[cfg(target_arch = "x86")]
pub const SURFACE_BASE: usize = paging::USER_BASE + 0x0400_0000;
#[cfg(target_arch = "x86_64")]
pub const SURFACE_BASE: usize = paging::USER_BASE + 0x3000_0000;

// 共有するシステムのファイル（shared_file）を読み取り専用で写す場所。1つにつき SHARED_SLOT ずつ
#[cfg(target_arch = "x86")]
pub const SHARED_BASE: usize = paging::USER_BASE + 0x1000_0000;
#[cfg(target_arch = "x86_64")]
pub const SHARED_BASE: usize = paging::USER_BASE + 0x6000_0000;
pub const SHARED_SLOT: usize = 0x200_0000; // 32MB（辞書は 24MB まで。remote_update::DICTIONARY_LIMIT）
pub const SHARED_SLOTS: usize = 8;

// アプリの先頭にあるヘッダ（apps/kingy/src/lib.rs の Header と同じ並び）
//   0: "KNGY"   4: 版   5: type（0 = app, 1 = service, 2 = web）   6: コネクタの数
//   7: 一覧から隠す（0 = 表示。以前のヘッダでは予約バイトで 0）
//   8: 起動する番地   16: 画面として動くときの権限（READ などを足したもの）
//   17: ユーザーがウィンドウの大きさを変えられない（0 = 変えられる）
//   18: 開けるファイルの拡張子（小文字。改行区切り）の位置（アプリの先頭から。u32）・大きさ（u16。0 はなし）
//   24: 名前（32byte。残りは 0）× 言語の数（language::Language の順）
//   88: タスクバー用のアイコン（16×16 の PNG）の位置・大きさ（アプリの先頭から。u32 × 2。大きさ 0 はなし）
//   96: アイコン（32×32 の PNG）の位置・大きさ
//   104: ウィンドウの中身の最小の幅・高さ、最大の幅・高さ（論理。u16 × 4。0 は決めない）
//   112〜: コネクタ × 数。1つは 736byte
//     0: 名前（16byte）   16: 呼ばれる番地（8byte）   24: 権限（READ などを足したもの）
//     25: 1 なら、引数 path のフォルダーのアプリを動かす（AI に使わせるかは、そのアプリの権限で決める）
//     32: 英語の説明（128byte。空なら AI のツールにしない）   160: 引数の JSON Schema（256byte）
//     416: チャットに出す文（160byte × 言語の数。language::Language の順）。「する|した|できなかった」を | で区切る
const MAGIC: &[u8] = b"KNGY";
const VERSION: u8 = 6;
const HIDDEN: usize = 7;
const ENTRY: core::ops::Range<usize> = 8..16;
const APP_PERMISSIONS: usize = 16;
const FIXED_SIZE: usize = 17;
const FILE_TYPES: usize = 18;
pub const FILE_TYPES_SIZE: usize = 512; // 拡張子をまとめた大きさの上限
const TITLES: usize = 24;
const TITLE_SIZE: usize = 32;
const SIZE_LIMITS: usize = 104;
pub const HEADER_SIZE: usize = 112;
const NAME_SIZE: usize = 16;
const PERMISSIONS: usize = 24;
const DESCRIPTION: core::ops::Range<usize> = 32..160;
const PARAMETERS: core::ops::Range<usize> = 160..416;
const LABELS: core::ops::Range<usize> = 416..736;
pub const CONNECTOR_SIZE: usize = 736;

// タスクの権限。アプリはヘッダに書いた権限（DECLARED）と INTERACTIVE、コネクタ経由で動くサービスはコネクタに書いた権限だけ持つ
pub const READ: u8 = 1;        // ファイルを読む
pub const WRITE: u8 = 2;       // ファイルを書く
pub const EXTERNAL: u8 = 4;    // ネットワークを使う
pub const SETTINGS: u8 = 0x20; // 設定を変える
pub const INTERACTIVE: u8 = 0x80; // アプリを開く・音を出す・ほかのタスクを終わらせる（画面を持つアプリだけ）
pub const UPDATE: u8 = crate::remote_update::UPDATE_PERMISSION; // 検証済みの更新アプリに付ける
pub const SYSTEM: u8 = 0x10;   // 電源を切る・再起動する（シェルだけに付ける）
pub const ALL: u8 = DECLARED | INTERACTIVE | SYSTEM;
pub const DECLARED: u8 = READ | WRITE | EXTERNAL | SETTINGS;

// ツール1つの記録。アプリ名 16byte, コネクタ名 16byte, 権限 8byte（1byte 目が権限、2byte 目がコネクタの表の 25）, 説明 128byte, 引数 256byte, 文 320byte
pub const TOOL_SIZE: usize = 744;

// エラーで止められたときの終了コード
pub const KILLED: u64 = u64::MAX;
pub const PANIC: u64 = 101;

// HTML アプリのパッケージ（機械語を持たない。WEB_RUNTIME が中身を動かす）
const WEB: u8 = 2;
pub const WEB_RUNTIME: &[u8] = b"webapp";
// WEB_RUNTIME がパッケージのコネクタを受けるコネクタ。リクエストの前に「コネクタの名前\n」を付けて渡す
pub const WEB_CONNECTOR: &[u8] = b"web";

pub fn is_web(binary: &[u8]) -> bool {
    has_header(binary) && binary[5] == WEB
}

// 先頭が、このカーネルで動くアプリのヘッダか
pub fn has_header(binary: &[u8]) -> bool {
    binary.get(..HEADER_SIZE).is_some_and(|header| &header[..4] == MAGIC && header[4] == VERSION)
}

pub fn visible(header: &[u8; HEADER_SIZE]) -> bool {
    header[HIDDEN] == 0
}

pub fn resizable(header: &[u8; HEADER_SIZE]) -> bool {
    header[FIXED_SIZE] == 0
}

// 開けるファイルの拡張子の (位置, 大きさ)。なければ None
pub fn file_types(header: &[u8; HEADER_SIZE]) -> Option<(usize, usize)> {
    let at = &header[FILE_TYPES..FILE_TYPES + 6];
    let len = u16::from_le_bytes([at[4], at[5]]) as usize;
    (1..=FILE_TYPES_SIZE).contains(&len).then_some((u32::from_le_bytes([at[0], at[1], at[2], at[3]]) as usize, len))
}

// ウィンドウの中身の (最小の幅, 高さ), (最大の幅, 高さ)。0 は決めない
pub fn size_limits(header: &[u8; HEADER_SIZE]) -> ((usize, usize), (usize, usize)) {
    let at = |i: usize| u16::from_le_bytes([header[SIZE_LIMITS + 2 * i], header[SIZE_LIMITS + 2 * i + 1]]) as usize;
    ((at(0), at(1)), (at(2), at(3)))
}

// ヘッダを確かめて、コネクタの表を返す
fn connectors(binary: &[u8]) -> Option<&[u8]> {
    if !has_header(binary) {
        return None;
    }
    binary.get(HEADER_SIZE..HEADER_SIZE + binary[6] as usize * CONNECTOR_SIZE)
}

// ヘッダに書かれた、今の言語の名前（なければ英語の名前）。どちらもなければ空
pub fn title(header: &[u8; HEADER_SIZE]) -> &[u8] {
    let title = |language: usize| {
        let title = &header[TITLES + language * TITLE_SIZE..][..TITLE_SIZE];
        &title[..title.iter().position(|&c| c == 0).unwrap_or(TITLE_SIZE)]
    };
    Some(title(language::current() as usize)).filter(|title| !title.is_empty()).unwrap_or(title(0))
}

// ヘッダに書かれた番地。アプリの機械語の中を指していなければ None
fn code_addr(binary: &[u8], bytes: &[u8]) -> Option<usize> {
    let addr = usize::try_from(u64::from_le_bytes(bytes.try_into().ok()?)).ok()?;
    let start = paging::USER_BASE + HEADER_SIZE + connectors(binary)?.len();
    (start..paging::USER_BASE + binary.len()).contains(&addr).then_some(addr)
}

// ランチャーから起動するときに、実行を始める番地
pub fn entry(binary: &[u8]) -> Option<usize> {
    code_addr(binary, binary.get(ENTRY)?)
}

// name のコネクタが呼ばれたときに、(実行を始める番地, サービスに持たせる権限)。ヘッダの表にない名前は None
pub fn connector(binary: &[u8], name: &[u8]) -> Option<(usize, u8)> {
    let found = find_connector(binary, name)?;
    Some((code_addr(binary, &found[NAME_SIZE..PERMISSIONS])?, found[PERMISSIONS] & DECLARED))
}

// パッケージ（is_web）のコネクタの権限。表にない名前は None
// アプリが画面として動くときの権限。HTML アプリなら、ランタイムではなくパッケージのヘッダを渡す
pub fn permissions(binary: &[u8]) -> u8 {
    binary.get(APP_PERMISSIONS).copied().unwrap_or(0) & DECLARED | INTERACTIVE
}

pub fn web_connector(binary: &[u8], name: &[u8]) -> Option<u8> {
    Some(find_connector(binary, name)?[PERMISSIONS] & DECLARED)
}

fn find_connector<'a>(binary: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    if name.is_empty() || name.len() > NAME_SIZE {
        return None;
    }
    let mut padded = [0; NAME_SIZE];
    padded[..name.len()].copy_from_slice(name);
    connectors(binary)?.chunks_exact(CONNECTOR_SIZE).find(|c| c[..NAME_SIZE] == padded)
}

// アプリの先頭 prefix（ヘッダとコネクタの表まで入っていればよい）にある、説明つきのコネクタの記録。
// app は「アプリ.コネクタ」のアプリの名前。each が false を返したら止める
pub fn tools(prefix: &[u8], app: &[u8], mut each: impl FnMut(&[u8; TOOL_SIZE]) -> bool) {
    if !has_header(prefix) || app.len() > NAME_SIZE {
        return;
    }
    let table = prefix[HEADER_SIZE..].chunks_exact(CONNECTOR_SIZE).take(prefix[6] as usize);
    for connector in table.filter(|c| c[DESCRIPTION.start] != 0) {
        let mut tool = [0; TOOL_SIZE];
        tool[..app.len()].copy_from_slice(app);
        tool[16..32].copy_from_slice(&connector[..NAME_SIZE]);
        tool[32] = connector[PERMISSIONS] & DECLARED;
        tool[33] = connector[PERMISSIONS + 1];
        tool[40..168].copy_from_slice(&connector[DESCRIPTION]);
        tool[168..424].copy_from_slice(&connector[PARAMETERS]);
        tool[424..].copy_from_slice(&connector[LABELS]);
        if !each(&tool) {
            return;
        }
    }
}

// アプリの先頭から何 byte を、読み取り専用でほかのタスクと共有してよいか（crates/sdk/app.ld がファイルの最後に書く。なければ 0）
pub fn shared_size(app: &[u8]) -> usize {
    let Some(tail) = app.len().checked_sub(8).map(|at| &app[at..]) else {
        return 0;
    };
    let size = u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]) as usize;
    if &tail[..4] != b"KSHR" || size % memory::PAGE_SIZE != 0 || size > app.len() - 8 {
        return 0;
    }
    size
}

// アプリ専用のアドレス空間を作って、アプリとスタックにページを登録し、アプリを読み込む。
// 先頭の shared byte は、app のページ（カーネルが持ち続けるもの）をそのまま読み取り専用で写す
pub fn load(app: &[u8], shared: usize) -> usize {
    if app.len() > APP_SIZE {
        panic!(); // アプリ用の領域に入りきらない
    }

    let code = shared_size(app); // 機械語と読み取り専用のデータの大きさ
    let space = paging::new_address_space();
    // ページはアプリの大きさの分だけ渡す（.bss もファイルに入っている）
    for (i, chunk) in app.chunks(memory::PAGE_SIZE).enumerate() {
        if i * memory::PAGE_SIZE < shared {
            paging::map_shared_page(space, paging::USER_BASE + i * memory::PAGE_SIZE, chunk.as_ptr() as usize, true); // カーネルからはページの物理番地がそのまま見える
            continue;
        }
        let page = memory::alloc_user().unwrap();
        unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), page as *mut u8, chunk.len()) }; // カーネルからはページの物理番地がそのまま見える
        let access = match code {
            0 => paging::Access::All,
            code if i * memory::PAGE_SIZE < code => paging::Access::Code,
            _ => paging::Access::Data,
        };
        paging::map_user_page(space, paging::USER_BASE + i * memory::PAGE_SIZE, page, access);
    }
    for offset in (0..STACK_SIZE).step_by(memory::PAGE_SIZE) {
        paging::map_user_page(space, STACK_BOTTOM + offset, memory::alloc_user().unwrap(), paging::Access::Data);
    }
    space
}

// space の REQUEST_BASE に、parts をつないだものを写す。メモリが足りなければ false
pub fn map_request(space: usize, parts: &[&[u8]]) -> bool {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut bytes = parts.iter().flat_map(|p| p.iter().copied());
    for i in 0..len.div_ceil(memory::PAGE_SIZE) {
        let Some(page) = memory::alloc_user() else {
            return false;
        };
        let n = (len - i * memory::PAGE_SIZE).min(memory::PAGE_SIZE);
        let dst = unsafe { core::slice::from_raw_parts_mut(page as *mut u8, n) }; // カーネルからはページの物理番地がそのまま見える
        for (d, b) in dst.iter_mut().zip(&mut bytes) {
            *d = b;
        }
        paging::map_user_page(space, REQUEST_BASE + i * memory::PAGE_SIZE, page, paging::Access::Data);
    }
    true
}

// buffer から pages ページを、space の SURFACE_BASE に写す
pub fn map_surface(space: usize, buffer: usize, pages: usize) {
    for i in 0..pages {
        paging::map_user_page(space, SURFACE_BASE + i * memory::PAGE_SIZE, buffer + i * memory::PAGE_SIZE, paging::Access::Data);
    }
}

// space のヒープを bytes だけ伸ばして、end を新しい終わりにする。メモリが足りなければ false（end は足せたところまで進む）。
// reserved は、アプリが RESERVE の中で持っているページ数
pub fn grow_heap(space: usize, end: &mut usize, bytes: usize, reserved: usize) -> bool {
    let Some(new_end) = end.checked_add(bytes).and_then(|e| e.checked_next_multiple_of(memory::PAGE_SIZE)) else {
        return false;
    };
    if new_end > HEAP_BASE + HEAP_MAX || new_end - HEAP_BASE + reserved * memory::PAGE_SIZE > RESIDENT_MAX {
        return false;
    }
    while *end < new_end {
        let Some(page) = memory::alloc_user() else {
            return false;
        };
        paging::map_user_page(space, *end, page, paging::Access::Data);
        *end += memory::PAGE_SIZE;
    }
    true
}

// 新しいアプリやスレッドが初めて動くときに来る場所。Ring3 に降りて、switch_stack が復元した番地とスタック（ebp / rbp）で実行を始める
#[unsafe(naked)]
pub extern "C" fn enter() -> ! {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!(
        // x87 の仮数精度を f64 と同じ 53 bit にする。
        "fninit", "push 0x027F", "fldcw [esp]", "add esp, 4",
        "push 0x1F80", "ldmxcsr [esp]", "add esp, 4",
        "xorps xmm0, xmm0", "xorps xmm1, xmm1", "xorps xmm2, xmm2", "xorps xmm3, xmm3",
        "xorps xmm4, xmm4", "xorps xmm5, xmm5", "xorps xmm6, xmm6", "xorps xmm7, xmm7",
        // cdecl: 戻り先の次に引数を並べる。call の直前は 16 byte 境界。
        "lea eax, [ebp-20]", "mov [eax+4], esi", "mov [eax+8], edi",
        "push {ss}", "push eax", "push 0x202", "push {cs}", "push ebx",
        "call {release}", // アプリのスタックに書いてから放す（ページフォールトの中でロックを取り直さないように）
        "mov ax, {ss}", "mov ds, ax", "mov es, ax", "xor eax, eax",
        "mov fs, ax", "mov gs, ax", "xor ecx, ecx", "xor edx, edx", "iretd",
        ss = const gdt::USER_DATA | 3, cs = const gdt::USER_CODE | 3,
        release = sym crate::lock::release,
    );
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "call {release}",
        "mov rdi, r13",
        "mov rsi, r14",
        // 小数と SSE のレジスタをまっさらにする（前に動いていたタスクの中身を見せない）
        "fninit",
        "push 0x1F80",
        "ldmxcsr [rsp]",
        "add rsp, 8",
        "xorps xmm0, xmm0", "xorps xmm1, xmm1", "xorps xmm2, xmm2", "xorps xmm3, xmm3",
        "xorps xmm4, xmm4", "xorps xmm5, xmm5", "xorps xmm6, xmm6", "xorps xmm7, xmm7",
        "xorps xmm8, xmm8", "xorps xmm9, xmm9", "xorps xmm10, xmm10", "xorps xmm11, xmm11",
        "xorps xmm12, xmm12", "xorps xmm13, xmm13", "xorps xmm14, xmm14", "xorps xmm15, xmm15",
        // iretq が取り出す5つを積んで、Ring3 に降りる
        "push {ss}",           // スタックの番号（Ring3）
        "lea rax, [rbp-8]",    // 関数が呼ばれた直後と同じ並び（rsp + 8 が 16 の倍数）にする
        "push rax",            // スタックの番地
        "push 0x202",          // フラグ（割り込み有効）
        "push {cs}",           // コードの番号（Ring3）
        "push r12",            // 実行を始める番地
        "iretq",
        ss = const gdt::USER_DATA | 3,
        cs = const gdt::USER_CODE | 3,
        release = sym crate::lock::release,
    )
}
