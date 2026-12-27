use crate::table::Table;
use crate::{cores, exception::Fault, desktop, embed, reserve, gdt, graphics, keyboard, launcher, lock, memory, net, paging, profile, syscall, system_ui, user};
use core::sync::atomic::{AtomicBool, Ordering};

// アプリの数は決めない。空きメモリが LOW_MEMORY を切っていたら起動しない
const LOW_MEMORY: usize = 16 * 1024 * 1024;
const SERVICES: usize = 4;       // 同時に動かせるサービス（コネクタ経由で起動した、画面を持たないアプリ）の数
const THREADS: usize = 32;       // 1つのアプリが同時に持てる、最初のもの以外のスレッドの数
pub const CHILDREN: usize = 16;  // 同時に動かせる子のタスク（親の窓の一部に絵を出す。embed.rs）の数
const HOME: usize = 0;           // タスク0 = ホーム画面（カーネル）
const STACK_SIZE: usize = 32768; // アプリごとのカーネルスタック（割り込みやシステムコールの処理に使う）
const STACK_PAGES: usize = 1 + STACK_SIZE / memory::PAGE_SIZE; // 先頭の1ページは fxsave の 512 byte を置く
const STACK_MARK: u64 = 0x4B49_4E47_5953_544B; // スタックのいちばん下に置く印。消えていたら、スタックがあふれた
const SLICE: u64 = 10;           // 1つのタスクを続けて動かす時間（ms）

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Home,
    App,
    Service, // コネクタ経由で起動した、画面を持たないアプリ
    Child,   // 親の窓の一部に絵を出す（embed.rs）
    Thread,  // アプリの2つ目からのスレッド（spawn_thread）。アドレス空間や権限などは、最初のスレッドのタスク（owner）が持つ
    Worker,  // カーネルの時間のかかる仕事（spawn_worker）
    Idle,    // 起動したコア以外の、することがないとき（コアごとに 1 つ）
}

// 前面のタスクが出している確認の画面
#[derive(Clone, Copy, PartialEq)]
enum Confirmation {
    Closed,
    Asking { hold: bool }, // ユーザーの返事を待っている。hold なら、許されても閉じない
    Holding,               // 許された更新を書き込んでいる
}

#[derive(Clone, Copy)]
struct Task {
    used: bool,
    kind: Kind,
    owner: usize,  // Thread だけが持つ。アプリの最初のスレッドのタスク
    running: bool, // どこかのコアで動いている
    first_core: bool, // 起動したコアでだけ動かす
    stack: usize,  // カーネルスタックと fxsave の場所（STACK_PAGES ページ）。タスクが終わっても、次に使うタスクのために残す
    screen: usize, // 最後に表示した画面の控え（アプリだけ。0 = なし）
    app: usize,    // launcher の何番目か
    space: usize,  // アドレス空間
    rsp: usize,    // 止めたときのカーネルスタックの位置
    text_y: usize, // write で次に書く行
    heap_end: usize, // アプリのヒープの終わり（ここから先はまだページがない）
    frame_buffer: usize,
    drawing_frame: bool,
    surface: usize,       // アプリに写してあるバッファ（0 = なし）。frame_buffer と同じなら、アプリが直接描いている
    surface_pages: usize, // その大きさ。写したページはアドレス空間のものなので、アプリが終わるときに一緒に返される
    opener: usize,       // このアプリを起動したタスク。終わったら、そこが前に戻る
    call: Option<Call>,  // サービスだけが持つ
    waiting: bool,       // コネクタやユーザーの返事を待っている（その間は動かさない）
    sleep_until: u64,    // WAIT で眠っている期限（起動してからの ms）。眠っていなければ 0
    woken: bool,         // 前に WAIT から戻った後に、起こすきっかけが届いた
    address: usize,      // WAIT_ADDRESS で待っている番地（0 = なし）
    result: Option<u64>, // 返ってきた返事の大きさ
    confirmed: bool,     // 確認を求めたシステムコールへの返事
    close_requested: bool,
    handles_close: bool,
    killed: bool,        // 終わらせる。どのスレッドも、ユーザー空間との境界で終わる
    ending: (u64, Option<Fault>), // killed のときの、終了コードとエラー
    threaded: bool,      // スレッドを作ったことがある
    permissions: u8,     // 使える権限（user::READ など）。サービスはコネクタに書いた分だけ
    doomed: bool,        // カーネルの中でメモリが足りなくなった。システムコールから戻るときに終わらせる
    scratch: usize,      // doomed のとき、書き込み先の代わりに写す使い捨てのページ（0 = まだない）
    shared: usize,       // アプリの先頭から、ほかのタスクと共有している読み取り専用の大きさ（launcher::attach）
}

// コネクタの呼び出し
#[derive(Clone, Copy)]
struct Call {
    trial_start: Option<u64>,
    trial_budget: u64,
    driver: bool,
    operation: Option<[u64;6]>,
    caller: usize, // 返事を待っているタスク
    buf: usize,    // 返事を書く場所（caller のアドレス空間の番地）
    len: usize,
}

impl Task {
    // アプリが画面のバッファに直接描いている
    fn direct(&self) -> bool {
        self.surface != 0 && self.surface == self.frame_buffer
    }

    // どのコアで動かしてもよい
    fn movable(&self) -> bool {
        matches!(self.kind, Kind::App | Kind::Service | Kind::Child | Kind::Thread) && !self.first_core
    }

    // 順番を渡してよい
    fn ready(&self) -> bool {
        let frozen = crate::power::frozen() && !matches!(self.kind, Kind::Home | Kind::Worker);
        self.used && !frozen && !self.waiting && (self.sleep_until <= crate::timer::ticks() || if self.address != 0 { self.leaving() } else { self.woken })
    }

    // ユーザー空間との境界で終わる
    fn leaving(&self) -> bool {
        self.killed || self.close_requested && !self.handles_close
    }

    const EMPTY: Task = Task {
        used: false,
        kind: Kind::Home,
        owner: HOME,
        running: false,
        first_core: false,
        stack: 0,
        screen: 0,
        app: 0,
        space: 0,
        rsp: 0,
        text_y: 0,
        heap_end: 0,
        frame_buffer: 0,
        drawing_frame: false,
        surface: 0,
        surface_pages: 0,
        opener: HOME,
        call: None,
        waiting: false,
        sleep_until: 0,
        woken: false,
        address: 0,
        result: None,
        confirmed: false,
        close_requested: false,
        handles_close: false,
        killed: false,
        ending: (0, None),
        threaded: false,
        permissions: user::ALL,
        doomed: false,
        scratch: 0,
        shared: 0,
    };
}

// タスクの番号で引く。足りなくなったら伸ばす（slot）
static mut TASKS: Table<Task> = Table::new(&Task::EMPTY);

static mut CURRENT: [usize; cores::MAX] = [HOME; cores::MAX]; // コアごとの、動いているタスク
static mut CURRENT_APP: [usize; cores::MAX] = [HOME; cores::MAX]; // そのアプリの、最初のスレッドのタスク
static mut IDLE: [usize; cores::MAX] = [HOME; cores::MAX]; // コアごとの、することがないときのタスク
static mut CALLED: [bool; cores::MAX] = [false; cores::MAX]; // 休んでいるコアを起こした
static SLICE_OVER: [AtomicBool; cores::MAX] = [const { AtomicBool::new(false) }; cores::MAX]; // 続けて動かす時間が終わった
static mut FOREGROUND: usize = HOME; // キーボードを受け取るタスク
static mut CONFIRMATION: Confirmation = Confirmation::Closed;
static mut DESKTOP: usize = 0;       // デスクトップのアプリのタスク（0 = なし）
static mut DESKTOP_CRASHES: usize = 0;
const DESKTOP_LIMIT: usize = 3;      // この回数落ちたら、起動し直さない

fn tasks() -> &'static mut Table<Task> {
    unsafe { &mut *(&raw mut TASKS) }
}

// paging::init の後に呼ぶ
pub fn init() {
    let home = slot(Kind::Home).expect("no memory for the home task");
    (tasks()[home].used, tasks()[home].running) = (true, true);
}

// 空いているタスクの番号を探す。なければ表を伸ばす。カーネルスタックも用意する。メモリが足りなければ None
fn slot(kind: Kind) -> Option<usize> {
    let count = tasks().len();
    let task = match kind {
        Kind::Home => HOME,
        _ => (1..count).find(|&t| !tasks()[t].used && embed::free(t)).unwrap_or(count.max(1)),
    };
    if !(tasks().reach(task) && desktop::reach(task) && embed::reach(task) && reserve::reach(task)) {
        return None;
    }
    if tasks()[task].stack == 0 {
        tasks()[task].stack = memory::alloc_contiguous(STACK_PAGES)?;
        unsafe { (stack_bottom(task) as *mut u64).write(STACK_MARK) };
    }
    tasks()[task].kind = kind;
    Some(task)
}

fn kind(task: usize) -> Option<Kind> {
    tasks().get(task).filter(|t| t.used).map(|t| t.kind)
}

// 動いているアプリ（窓を持つタスク）
pub fn is_app(task: usize) -> bool {
    kind(task) == Some(Kind::App)
}

fn stack_top(task: usize) -> usize {
    tasks()[task].stack + STACK_PAGES * memory::PAGE_SIZE
}

fn stack_bottom(task: usize) -> usize {
    tasks()[task].stack + memory::PAGE_SIZE
}

// スタックがあふれていたら、ログに書いて印を戻す（あふれた先のメモリは、もう壊れているかもしれない）
fn check_stack(task: usize) {
    if tasks()[task].stack == 0 {
        return;
    }
    let mark = stack_bottom(task) as *mut u64;
    if unsafe { mark.read() } != STACK_MARK {
        crate::log::line(&[crate::log::Part::Text(b"process: kernel stack overflow in task "), crate::log::Part::Number(task as u64)]);
        unsafe { mark.write(STACK_MARK) };
    }
}

fn fpu(task: usize) -> usize {
    tasks()[task].stack
}

// アプリが最後に表示した画面
pub fn screen(task: usize) -> Option<usize> {
    let screen = tasks().get(task)?.screen;
    (screen != 0).then_some(screen)
}

// アプリの画面のバッファのページ数
pub fn frame_pages() -> usize {
    graphics::app_size(graphics::pixel_width(), graphics::pixel_height(), graphics::scale()).div_ceil(memory::PAGE_SIZE)
}

pub fn free_pages(addr: usize, pages: usize) {
    if addr == 0 {
        return;
    }
    for page in 0..pages {
        memory::free(addr + page * memory::PAGE_SIZE);
    }
}

// ここから下は、割り込みを止めた状態で呼ぶ

// アプリの画面1枚が bytes になっても、動いているアプリの控えが入りきるか
pub fn screens_fit(bytes: usize) -> bool {
    let apps = (1..tasks().len()).filter(|&t| is_app(t)).count();
    let (used, total) = memory::usage();
    (total - used + apps * frame_pages()) * memory::PAGE_SIZE >= apps * bytes.div_ceil(memory::PAGE_SIZE) * memory::PAGE_SIZE
}

// 画面の大きさを変える前に呼ぶ。描きかけのフレームは今の大きさで借りているので、返す。
// アプリに写してあるバッファは、アプリが surface で借り直すまで残す（古い大きさのまま描かれても、他を壊さない）
pub fn drop_frames() {
    for task in tasks().iter_mut() {
        if task.frame_buffer != 0 && !task.direct() {
            free_pages(task.frame_buffer, frame_pages());
        }
        task.frame_buffer = 0;
        task.drawing_frame = false;
    }
}

// 画面の大きさを変えた後に呼ぶ。old_pages は前の frame_pages。
// 控えてあった画面は大きさが違うので、借り直して黒にする。借りられなかったアプリは終わらせる
pub fn reset_screens(old_pages: usize) {
    for task in (1..tasks().len()).filter(|&t| is_app(t)) {
        free_pages(core::mem::take(&mut tasks()[task].screen), old_pages);
    }
    for task in (1..tasks().len()).filter(|&t| is_app(t)) {
        match memory::alloc_contiguous(frame_pages()) {
            Some(screen) => tasks()[task].screen = screen,
            None => {
                desktop::remove(task);
                tasks()[task].killed = true; // 控えがない間は描かない（canvas が None）
            }
        }
    }
    wake_all();
    desktop::reset_layout(); // 起動中でも、シェルの窓はもうある
    if system_ui::booting() {
        graphics::clear(graphics::color::BLACK);
        return;
    }
    redraw();
}

// task が次に選ばれたら、space の entry から args を引数にして動き出すようにする
fn start(task: usize, app: usize, space: usize, entry: usize, args: [usize; 2]) {
    start_at(task, app, space, entry, args, user::STACK_TOP, user::enter as *const ());
}

fn start_at(task: usize, app: usize, space: usize, entry: usize, args: [usize; 2], stack: usize, enter: *const ()) {
    // switch_stack が保存レジスタを取り出して、enter に ret するように積んでおく
    let top = stack_top(task);
    #[cfg(target_arch = "x86")]
    let frame = [args[1], args[0], entry, stack, enter as usize]; // edi, esi, ebx, ebp, eip
    #[cfg(target_arch = "x86_64")]
    let frame = [0, args[1], args[0], entry, 0, stack, enter as usize]; // r15, r14, r13, r12, rbx, rbp, rip
    let rsp = top - size_of_val(&frame);
    unsafe { (rsp as *mut usize).copy_from_nonoverlapping(frame.as_ptr(), frame.len()) };
    tasks()[task] = Task {
        used: true,
        kind: tasks()[task].kind,
        stack: tasks()[task].stack,
        screen: tasks()[task].screen,
        app,
        space,
        rsp,
        text_y: syscall::TEXT_TOP,
        heap_end: user::HEAP_BASE,
        ..Task::EMPTY
    };
    reserve::reset(task);
    call_cores();
}

// アプリを起動して、前に出す。permissions は持たせる権限（user::permissions）。argument は、アプリに渡す引数（開くファイルの道すじ。なければ空）
pub fn spawn(app: usize, binary: &[u8], entry: usize, permissions: u8, argument: &[u8]) -> bool {
    let Some(task) = create(app, binary, entry, permissions, argument) else {
        return false;
    };
    desktop::open(task);
    focus(task);
    true
}

// デスクトップのアプリを起動する。前に出すのは、最初の画面を描いてから（settle）
pub fn spawn_desktop(app: usize, binary: &[u8], entry: usize, permissions: u8) -> bool {
    let Some(task) = create(app, binary, entry, permissions, b"") else {
        return false;
    };
    desktop::open_background(task);
    tasks()[task].permissions |= user::SYSTEM; // 電源を切る・再起動するのは、シェル（スタートメニュー）
    unsafe { DESKTOP = task };
    true
}

// ホーム画面に出すものがなくなったら、デスクトップを前に出す。デスクトップがなければ起動する。ホームのタスクから呼ぶ
pub fn settle() {
    if unsafe { DESKTOP } == 0 {
        if unsafe { DESKTOP_CRASHES } < DESKTOP_LIMIT && !system_ui::is_crushed() && !launcher::open_desktop() {
            unsafe { DESKTOP_CRASHES = DESKTOP_LIMIT };
            system_ui::draw_home();
        }
        return;
    }
    let task = unsafe { DESKTOP };
    if graphics::fading() {
        if system_ui::fade_step() {
            redraw();
        }
        return;
    }
    if at_home() && !system_ui::is_crushed() && !launcher::has_error() && desktop::drawn(task) && system_ui::ready_to_show() {
        system_ui::fade_out(|| focus(task));
    }
}

pub fn is_desktop(task: usize) -> bool {
    task != 0 && task == unsafe { DESKTOP }
}

// デスクトップ（シェル）を何度も起動できなかった
pub fn shell_failed() -> bool {
    unsafe { DESKTOP == 0 && DESKTOP_CRASHES >= DESKTOP_LIMIT }
}

// Super キー。シェルを前に出して、Super キーを渡す（スタートメニューを開け閉めするのはシェル）。割り込みから呼ぶ
pub fn start_key() {
    let task = unsafe { DESKTOP };
    if task == 0 || holding() {
        return;
    }
    focus(task);
    keyboard::clear();
    for code in [0xE0, 0x5B, 0xE0, 0xDB] {
        keyboard::push(code);
    }
}

pub fn show_home() {
    focus(HOME);
}

fn create(app: usize, binary: &[u8], entry: usize, permissions: u8, argument: &[u8]) -> Option<usize> {
    let (used, total) = memory::usage();
    let screen = ((total - used) * memory::PAGE_SIZE >= LOW_MEMORY).then(|| memory::alloc_contiguous(frame_pages())).flatten();
    let Some((task, screen)) = screen.and_then(|screen| match slot(Kind::App) {
        Some(task) => Some((task, screen)),
        None => {
            free_pages(screen, frame_pages());
            None
        }
    }) else {
        launcher::out_of_memory();
        return None;
    };
    let shared = launcher::attach(binary);
    let space = user::load(binary, shared);
    if !user::map_request(space, &[argument]) {
        release(space, shared);
        free_pages(screen, frame_pages());
        return None;
    }
    tasks()[task].screen = screen; // 借りたページは 0 で埋まっている（黒）
    start(task, app, space, entry, [user::REQUEST_BASE, argument.len()]);
    tasks()[task].permissions = permissions;
    tasks()[task].shared = shared;
    tasks()[task].opener = current();
    Some(task)
}

// 同じ保存領域への複数の更新を重ねない。入れ子の読み取りや検証は許可する。
pub fn writing_service(app: usize) -> bool {
    tasks().iter().any(|t| t.used && t.app == app && t.call.is_some() && t.permissions & user::WRITE != 0)
}

// binary（launcher の app 番目）を画面のないサービスとして起動して、entry に request を渡す。
// サービスが使える権限は permissions だけ。
// 動いているタスクは、返事が来るまで待つ。返事は buf に入るだけ写して、その大きさを返す
// request は parts をつないだもの
pub fn call(app: usize, binary: &[u8], entry: usize, permissions: u8, parts: &[&[u8]], buf: usize, len: usize) -> Option<u64> {
    service(app, binary, entry, permissions, parts, buf, len, None)
}

// 署名を検査したホストからの機器操作だけを呼び出し元に返す。関数やアドレスは共有しない。
pub fn drive(app: usize, binary: &[u8], entry: usize, request: &[u8], mut run: impl FnMut([u64;6])->Option<u64>) -> bool {
    service(app, binary, entry, 0, &[request], 0, 0, Some(&mut run)) == Some(0)
}

type Operation<'a> = &'a mut dyn FnMut([u64;6])->Option<u64>;

fn service(app: usize, binary: &[u8], entry: usize, permissions: u8, parts: &[&[u8]], buf: usize, len: usize, mut driver: Option<Operation<'_>>) -> Option<u64> {
    // 常駐ドライバと通常のコネクタで枠を分ける。
    let used = tasks().iter().filter(|t|t.used && t.call.is_some_and(|c|c.driver==driver.is_some())).count();
    // ポインタ用の全スロットが使用中でも無線制御を開始できるようにする。
    if used >= if driver.is_some() { crate::js_driver::profiles::SLOTS + 1 } else { SERVICES } {
        return None;
    }
    let task = slot(Kind::Service)?;
    let shared = launcher::attach(binary);
    let space = user::load(binary, shared);
    if !user::map_request(space, parts) {
        release(space, shared);
        return None;
    }
    start(task, app, space, entry, [user::REQUEST_BASE, parts.iter().map(|p| p.len()).sum()]);
    tasks()[task].permissions = permissions;
    tasks()[task].shared = shared;

    let caller = current();
    tasks()[task].call = Some(Call { caller, buf, len, trial_start: None, trial_budget: 5000, driver: driver.is_some(), operation: None });
    tasks()[caller].result = None;
    let mut started = crate::timer::ticks();
    let mut operations = 0;
    loop {
        tasks()[caller].waiting = true;
        schedule();
        // サービスが終了した場合、同じタスク番号がすでに再利用されていることもある。
        let Some(run) = driver.as_mut() else {return tasks()[caller].result};
        let Some(args) = tasks()[task].call.as_mut()
            .filter(|call|call.caller == caller && call.driver)
            .and_then(|call| call.operation.take()) else {return tasks()[caller].result};
        let start = crate::timer::ticks();
        // JS 実行時間とは別に、機器待ちを含む一連の操作にも上限を設ける。
        operations += 1;
        let exhausted = operations > 32768 || start.wrapping_sub(started) >= 60000;
        let result = if exhausted { None } else { run(args) };
        // 機器応答を待った時間は JS の実行時間に含めない。
        let elapsed = crate::timer::ticks().wrapping_sub(start);
        let child = &mut tasks()[task];
        if let Some(call) = child.call.as_mut() && let Some(t) = call.trial_start.as_mut() {
            // 受信した入力ごとに実行時間を区切る。割り込みやポーリングから JS は呼ばない。
            if args[0] == 200 && result.is_some_and(|n| n > 0) {
                operations = 0;
                started = crate::timer::ticks();
                *t = started;
                call.trial_budget = 250;
            } else if exhausted || crate::timer::ticks().wrapping_sub(started) >= 60000 {
                *t = crate::timer::ticks().wrapping_sub(5000);
            } else {
                *t = t.wrapping_add(elapsed);
            }
        }
        child.result = result;
        child.waiting = false;
    }
}

// 動いているアプリと同じものを、子のタスクとして起動する（embed.rs）。子のタスクの番号を返す
pub fn spawn_child(argument: &[u8]) -> Option<usize> {
    let parent = current();
    if !is_app(parent) || count(Kind::Child) >= CHILDREN {
        return None;
    }
    let task = slot(Kind::Child)?;
    let app = tasks()[parent].app;
    let (binary, _) = launcher::load(launcher::name(app))?;
    let entry = user::entry(binary)?;
    if !embed::open(task, parent) {
        return None;
    }
    let shared = launcher::attach(binary);
    let space = user::load(binary, shared);
    if !user::map_request(space, &[argument]) {
        release(space, shared);
        embed::exited(task);
        return None;
    }
    start(task, app, space, entry, [user::REQUEST_BASE, argument.len()]);
    tasks()[task].permissions = tasks()[parent].permissions; // TBD: ページに渡す権限を絞る
    tasks()[task].shared = shared;
    crate::log::line(&[crate::log::Part::Text(b"child "), crate::log::Part::Text(launcher::name(app))]);
    Some(task)
}

// カーネルの時間のかかる仕事を、専用のタスクで動かす。work は割り込みを止めた状態で始まり、待つ間は rest で順番を譲る
pub fn spawn_worker(work: extern "C" fn()) -> bool {
    let Some(task) = slot(Kind::Worker) else {
        return false;
    };
    start_at(task, 0, paging::kernel_space(), work as usize, [0; 2], 0, enter_worker as *const ());
    true
}

// 新しい仕事が初めて動くときに来る場所。指定された仕事をして、終わる
#[unsafe(naked)]
extern "C" fn enter_worker() -> ! {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!("call ebx", "call {finish}", finish = sym finish_worker);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!("call r12", "call {finish}", finish = sym finish_worker)
}

extern "C" fn finish_worker() -> ! {
    finish()
}

// 動いているタスクだけを終わらせる
fn finish() -> ! {
    tasks()[thread()].used = false;
    schedule(); // 終わったタスクは二度と選ばれないので、ここには戻ってこない
    unreachable!()
}

// 動いているアプリに、entry から argument を引数にして動くスレッドを足す。stack はスタックの上端
pub fn spawn_thread(entry: usize, stack: usize, argument: usize) -> Option<()> {
    let owner = current();
    if tasks().iter().filter(|t| t.used && t.kind == Kind::Thread && t.owner == owner).count() >= THREADS {
        return None;
    }
    let task = slot(Kind::Thread)?;
    start_at(task, tasks()[owner].app, tasks()[owner].space, entry, [argument, 0], stack & !15, user::enter as *const ());
    tasks()[task].owner = owner;
    tasks()[owner].threaded = true;
    Some(())
}

// 動いているスレッドを終わらせる。最初のスレッドなら、何もせずに戻る
pub fn exit_thread() {
    if thread() != current() {
        finish();
    }
}

// アプリのほかのスレッドがすべて止まるまで待つ（最初のスレッドから呼ぶ）
fn end_threads() {
    let owner = current();
    tasks()[owner].killed = true; // 動いているスレッドは、ユーザー空間との境界で終わる
    let mut called = false;
    loop {
        let mut running = false;
        for task in tasks().iter_mut().filter(|t| t.used && t.kind == Kind::Thread && t.owner == owner) {
            // 止まっているスレッドは、ユーザー空間から割り込まれたか、眠っているだけで、カーネルのものを持っていない
            (task.used, running) = (task.running, running | task.running);
        }
        if !running {
            return;
        }
        if !core::mem::replace(&mut called, true) {
            for core in sharing_cores() {
                SLICE_OVER[core].store(true, Ordering::Relaxed);
                cores::interrupt(core);
            }
        }
        lock::without(core::hint::spin_loop);
    }
}

// 動いているアプリのスレッドを動かしている、ほかのコア
fn sharing_cores() -> impl Iterator<Item = usize> {
    let (me, app) = (cores::index(), current());
    (0..cores::count()).filter(move |&core| core != me && app != HOME && unsafe { CURRENT_APP[core] } == app)
}

// 動いているアプリの番地 virt から pages ページを外して、返す。返したページの数を返す
pub fn unmap(virt: usize, pages: usize) -> usize {
    const BATCH: usize = 64;
    let space = space();
    let mut freed = 0;
    for first in (0..pages).step_by(BATCH) {
        let mut batch = [0; BATCH];
        let mut len = 0;
        for page in first..pages.min(first + BATCH) {
            if let Some(phys) = paging::unmap_user_page(space, virt + page * memory::PAGE_SIZE) {
                batch[len] = phys;
                len += 1;
            }
        }
        if len == 0 {
            continue;
        }
        // どのコアからも書けなくなってから返す
        paging::forget();
        sharing_cores().for_each(cores::forget_pages);
        for &phys in &batch[..len] {
            memory::free(phys);
        }
        freed += len;
    }
    freed
}

// 他のタスクに順番を譲る。どこにもやることがなければ、次の割り込みまで CPU を止める（割り込みを止めた状態で呼ぶ）
pub fn rest() {
    let now = crate::timer::ticks();
    schedule();
    if crate::timer::ticks() == now {
        lock::leave_and_halt();
        lock::enter();
    }
}

fn count(kind: Kind) -> usize {
    tasks().iter().filter(|t| t.used && t.kind == kind).count()
}

// 子のタスクの親（子でなければ None）
pub fn parent_of(task: usize) -> Option<usize> {
    (kind(task) == Some(Kind::Child)).then(|| embed::parent(task)).flatten()
}

// アドレス空間を解放して、共有していたアプリを使い終わったことを知らせる
fn release(space: usize, shared: usize) {
    paging::free_address_space(space);
    if shared > 0 {
        launcher::detach();
    }
}

// サービスが返事をして終わる。コネクタ経由で起動されていなければ、何もせずに戻る
pub fn reply(data: &[u8]) {
    let Some(call) = tasks()[current()].call else {
        return;
    };
    let caller = &mut tasks()[call.caller];
    if call.driver {
        caller.result = Some(u64::from(data != b"ok"));
    } else if call.caller == HOME {
        caller.result = Some(u64::from(!crate::js_driver::profiles::reply(data)));
    } else if paging::copy_to_user(caller.space, call.buf, &data[..data.len().min(call.len)]) {
        caller.result = Some(data.len() as u64);
    }
    exit(0, None)
}

// 動いているアプリを終わらせて、次のタスクに切り替える（exit システムコールや、アプリのエラーから呼ばれる）
pub fn exit(code: u64, fault: Option<Fault>) -> ! {
    let current = current();
    if thread() != current {
        // 最初のスレッドがカーネルの中で持っているものを片付けられるように、終わるのは任せる
        if !tasks()[current].killed {
            tasks()[current].ending = (code, fault);
            kill(current);
        }
        finish();
    }
    end_threads();
    net::socket::release(current); // 閉じ忘れた接続を切る
    profile::release(current);
    paging::switch(paging::kernel_space()); // 解放するアドレス空間を使ったままにしない
    release(tasks()[current].space, tasks()[current].shared);
    let buffer = tasks()[current].frame_buffer;
    if buffer != 0 && !tasks()[current].direct() {
        free_pages(buffer, frame_pages());
    }
    free_pages(core::mem::take(&mut tasks()[current].screen), frame_pages());
    let kind = tasks()[current].kind;
    tasks()[current].used = false;
    memory::refill_pool();
    wake_all(); // 窓の一覧が変わる。親は子が終わったことを RECV で知る
    let opener = core::mem::replace(&mut tasks()[current].opener, HOME);
    for task in tasks().iter_mut() {
        if task.opener == current {
            task.opener = HOME; // 戻る先がなくなった
        }
    }

    let crashed = code == user::KILLED || code == user::PANIC; // 落ちたときは、ホームで知らせる
    if crashed {
        use crate::log::Part;
        let rip = fault.map_or(0, |fault| fault.rip);
        crate::log::line(&[Part::Text(b"crash "), Part::Text(crate::launcher::name(tasks()[current].app)), Part::Text(b" code "), Part::Number(code), Part::Text(b" rip "), Part::Number(rip)]);
    }
    // 呼び出し元に返答したサービスは、1 回の処理ごとに終了する。
    let replied = tasks()[current].call.is_some_and(|call| tasks()[call.caller].result.is_some());
    if !crashed {
        use crate::log::Part;
        let event: &[u8] = if replied { b"reply " } else { b"exit " };
        crate::log::line(&[Part::Text(event), Part::Text(crate::launcher::name(tasks()[current].app)), Part::Text(b" code "), Part::Number(code)]);
    }
    if kind == Kind::App {
        let mut children = [0; CHILDREN];
        for (i, child) in embed::parent_exiting(current).enumerate() {
            children[i] = child;
        }
        for child in children.into_iter().filter(|&child| child != 0) {
            kill(child);
        }
    }
    if kind == Kind::Child {
        embed::exited(current); // 親は RECV で知る
    } else if let Some(call) = tasks()[current].call {
        tasks()[call.caller].waiting = false; // 返事なしで終わったら、呼び出しは失敗になる
    } else {
        desktop::remove(current);
        // デスクトップから起動したアプリが終わったら、次に手前の窓を前に出す
        let opener = if opener == unsafe { DESKTOP } { HOME } else { opener };
        if current == unsafe { DESKTOP } {
            unsafe { DESKTOP = 0 };
            if crashed {
                unsafe { DESKTOP_CRASHES += 1 };
            }
        }
        if foreground() == current {
            if crashed {
                system_ui::finished(code, fault);
                focus(HOME);
            } else if opener != HOME {
                focus(opener);
            } else {
                focus(desktop::front().unwrap_or(HOME));
            }
        } else {
            redraw();
        }
    }

    schedule(); // 終わったタスクは二度と選ばれないので、ここには戻ってこない
    unreachable!()
}

// 次のタスクに切り替える
pub fn schedule() {
    let (current, core, count) = (thread(), cores::index(), tasks().len());
    // 起動したコアにはいつもホームがいる。ほかのコアは、動かすものがなければ休む
    let next = (1..=count).map(|i| (current + i) % count).find(|&task| can_run(task, core));
    switch_to(next.unwrap_or(unsafe { IDLE[core] }));
}

// core 番のコアが、次に task を動かしてよいか
fn can_run(task: usize, core: usize) -> bool {
    let mine = task == thread();
    let task = &tasks()[task];
    if !task.ready() || task.running && !mine {
        return false;
    }
    match core {
        // ホームがすぐ動けるように、休んでいるコアがあれば任せる
        0 => task.kind != Kind::Idle && (mine || !task.movable() || resting().next().is_none()),
        _ => task.movable(),
    }
}

// 休んでいるコア
fn resting() -> impl Iterator<Item = usize> {
    (1..cores::count()).filter(|&core| unsafe { CURRENT[core] == IDLE[core] })
}

// 動かすものを待っているタスクの数だけ、休んでいるコアを起こす（割り込みを止めた状態で呼ぶ）
fn call_cores() {
    if resting().next().is_none() {
        return;
    }
    let waiting = tasks().iter().filter(|task| task.movable() && !task.running && task.ready()).count();
    for core in resting().take(waiting) {
        if !unsafe { core::mem::replace(&mut CALLED[core], true) } {
            cores::interrupt(core);
        }
    }
}

// core 番のコアを動かす準備をして、スタックの上端を返す
#[cfg(target_arch = "x86_64")]
pub fn prepare_core(core: usize) -> Option<usize> {
    lock::with(|| unsafe {
        if IDLE[core] == HOME {
            let task = slot(Kind::Idle)?;
            tasks()[task] = Task { used: true, kind: Kind::Idle, running: true, stack: tasks()[task].stack, space: paging::kernel_space(), ..Task::EMPTY };
            (IDLE[core], CURRENT[core], CURRENT_APP[core]) = (task, task, task);
        }
        Some(stack_top(IDLE[core]))
    })
}

// 起動したコア以外が、アプリを動かし続ける。することがなければ、呼ばれるまで止まる
#[cfg(target_arch = "x86_64")]
pub fn run_core() -> ! {
    loop {
        lock::enter();
        unsafe { CALLED[cores::index()] = false };
        schedule();
        if crate::power::sleeping() {
            crate::power::rest();
            lock::leave();
            unsafe { core::arch::asm!("nop") }; // sti の次の命令までは割り込まれない
        } else {
            lock::leave_and_halt();
        }
    }
}

// core_handler が呼ぶ。続けて動かす時間が終わっていたら true
#[cfg(target_arch = "x86_64")]
pub fn slice_over() -> bool {
    SLICE_OVER[cores::index()].swap(false, Ordering::Relaxed)
}

// 動いているタスクを、起動したコアに移す（割り込みを止めた状態で呼ぶ）
pub fn move_to_first_core() {
    tasks()[thread()].first_core = true;
    while cores::index() != 0 {
        schedule();
    }
}

pub fn leave_first_core() {
    tasks()[thread()].first_core = false;
}

// 動いているタスクを、wake されるか ms 経つまで眠らせる（割り込みを止めた状態で呼ぶ）。
// 前に戻ってから wake されていれば、すぐ戻る。調べてから眠るまでの間に届いたものを取りこぼさない
pub fn sleep(ms: u64) {
    let current = thread();
    if !tasks()[current].woken {
        tasks()[current].sleep_until = crate::timer::ticks().saturating_add(ms);
        schedule();
    }
    (tasks()[current].sleep_until, tasks()[current].woken) = (0, false);
}

// 動いているスレッドを、同じアプリのスレッドが address を wake_address するか、ms 経つまで眠らせる。起こされたら true
pub fn sleep_on(address: usize, ms: u64) -> bool {
    let current = thread();
    tasks()[current].address = address;
    tasks()[current].sleep_until = crate::timer::ticks().saturating_add(ms);
    schedule();
    tasks()[current].sleep_until = 0;
    core::mem::take(&mut tasks()[current].address) == 0
}

// 動いているアプリの、address で眠っているスレッドを count 個まで起こす。起こした数を返す
pub fn wake_address(address: usize, count: usize) -> usize {
    let app = current();
    let sleeping = tasks().iter_mut().enumerate().filter(|(i, t)| t.used && t.address == address && (*i == app || t.kind == Kind::Thread && t.owner == app));
    let mut woken = 0;
    for (_, task) in sleeping.take(count) {
        (task.address, task.sleep_until) = (0, 0);
        woken += 1;
    }
    call_cores();
    woken
}

// task が待っていたかもしれないことが起きた（割り込みを止めた状態で呼ぶ）
pub fn wake(task: usize) {
    if let Some(task) = tasks().get_mut(task) {
        task.woken = true;
    }
    call_cores();
}

// どのタスクに関わるか分からないことが起きた（割り込みを止めた状態で呼ぶ）
pub fn wake_all() {
    for task in tasks().iter_mut() {
        task.woken = true;
    }
    call_cores();
}

// 前にいるアプリのキーを読むタスクを起こす
pub fn wake_reader() {
    wake(embed::key_reader(foreground()));
}

// マウスが動いたら、アプリの順番を待たずにホームで処理する（割り込みから呼ぶ）
pub fn run_home() {
    if !tasks()[HOME].waiting {
        switch_to(HOME);
    }
}

fn switch_to(next: usize) {
    let current = thread();
    if next == current {
        return;
    }

    check_stack(current);
    unsafe {
        CURRENT[cores::index()] = next;
        CURRENT_APP[cores::index()] = if tasks()[next].kind == Kind::Thread { tasks()[next].owner } else { next };
    }
    (tasks()[current].running, tasks()[next].running) = (false, true);
    if next == HOME {
        paging::switch(paging::kernel_space());
    } else {
        paging::switch(tasks()[next].space);
        gdt::set_kernel_stack(stack_top(next));
    }
    // 小数と SSE のレジスタは、タスクごとに退避しておく（カーネルは使わないので、切り替えるときだけでいい）
    unsafe {
        #[cfg(target_arch = "x86")]
        core::arch::asm!("fxsave [{}]", in(reg) fpu(current), options(nostack));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("fxsave64 [{}]", in(reg) fpu(current), options(nostack));
        switch_stack(&raw mut tasks()[current].rsp, tasks()[next].rsp);
        #[cfg(target_arch = "x86")]
        core::arch::asm!("fxrstor [{}]", in(reg) fpu(current), options(nostack));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("fxrstor64 [{}]", in(reg) fpu(current), options(nostack)); // 順番が戻ってきた
    }
}

// 起動したコアのタイマー割り込みから呼ばれる
pub fn tick(ticks: u64) {
    let over = ticks % SLICE == 0;
    for core in (1..cores::count()).filter(|&core| unsafe { CURRENT[core] != IDLE[core] }) {
        if over {
            SLICE_OVER[core].store(true, Ordering::Relaxed);
        }
        cores::interrupt(core);
    }
    call_cores(); // 眠る期限が来たタスクと、待っているタスクを任せる
    if over {
        schedule();
    }
}

// ホームのほかに、起動したコアで動かすタスクがある
pub fn others_ready() -> bool {
    (1..tasks().len()).any(|task| can_run(task, 0))
}

// ほかのコアで動いているアプリが、止まるのを待つ。power::frozen の間に、起動したコアから呼ぶ
pub fn empty_cores() {
    let busy = || (1..cores::count()).filter(|&core| unsafe { CURRENT[core] != IDLE[core] });
    while busy().next().is_some() {
        for core in busy() {
            SLICE_OVER[core].store(true, Ordering::Relaxed);
            cores::interrupt(core);
        }
        lock::leave_and_halt();
        lock::enter();
    }
}

// ホームにやることがないとき：動けるタスクがあれば順番を譲り、なければ割り込みが来るまで止まる（割り込みを止めた状態で呼ぶ）
pub fn idle() {
    if others_ready() {
        schedule();
    } else {
        call_cores();
        lock::leave_and_halt();
        lock::enter();
    }
}

// Super+D。すべての窓を最小化して、デスクトップを出す
pub fn home() {
    let task = unsafe { DESKTOP };
    if task == 0 {
        return focus(HOME);
    }
    for window in (1..tasks().len()).filter(|&t| is_app(t) && t != task) {
        desktop::hide(window);
    }
    if foreground() == task {
        redraw();
    } else {
        focus(task);
    }
}

// ホーム画面が前に出ている
pub fn at_home() -> bool {
    unsafe { FOREGROUND == HOME }
}

// Alt+Tab
pub fn next() {
    turn(1);
}

// next の逆の順
pub fn previous() {
    turn(tasks().len() - 1);
}

fn turn(by: usize) {
    let count = tasks().len();
    let mut task = unsafe { FOREGROUND };
    for _ in 0..count {
        task = (task + by) % count;
        if is_app(task) && task != unsafe { DESKTOP } {
            focus(task);
            return;
        }
    }
}

pub fn foreground() -> usize {
    unsafe { FOREGROUND }
}

pub fn focus(task: usize) {
    if foreground() == task || holding() {
        return;
    }
    finish_confirmation(false);
    desktop::end_fullscreen();
    desktop::clear_clicks();
    unsafe { FOREGROUND = task };
    wake_all();
    if task != HOME {
        desktop::raise(task);
    }
    keyboard::clear();
    redraw();
}

pub fn minimize(task: usize) {
    desktop::hide(task);
    let next = desktop::front().unwrap_or(HOME);
    if foreground() == next {
        redraw();
    } else {
        focus(next);
    }
}

pub fn request_close(task: usize) {
    tasks()[task].close_requested = true;
    wake(task);
    if tasks()[task].handles_close {
        focus(task);
    }
}

pub fn poll_close_request() -> bool {
    let current = current();
    if !is_app(current) {
        return false;
    }
    let task = &mut tasks()[current];
    // 保留中の終了を、後から届いた最初の登録で取り消さない。
    if !task.close_requested {
        task.handles_close = true;
    }
    task.handles_close && core::mem::take(&mut task.close_requested)
}

// ほかのタスクを終わらせる。ユーザー空間との境界で終わる
pub fn kill(task: usize) -> bool {
    if task == HOME || matches!(kind(task), None | Some(Kind::Worker | Kind::Idle | Kind::Thread)) {
        return false;
    }
    if task == thread() {
        exit(0, None);
    }
    tasks()[task].killed = true;
    wake(task);
    // このタスクが返事を待っているサービスも終わらせる。サービスが終われば待つのをやめる
    for service in 0..tasks().len() {
        if kind(service) == Some(Kind::Service) && tasks()[service].call.is_some_and(|call| call.caller == task) {
            kill(service);
        }
    }
    if confirming() && foreground() == task {
        answer_confirmation(false);
    }
    true
}

// アプリをすべて終わらせて、デスクトップ（シェル）を起動し直す（settle が起動する）。呼んだアプリも終わる
pub fn restart_shell() -> ! {
    let current = current();
    for task in (1..tasks().len()).filter(|&task| task != current) {
        if matches!(kind(task), Some(Kind::App | Kind::Service | Kind::Child)) {
            kill(task);
        }
    }
    exit(0, None)
}

// ディスクやネットワークの処理を中断しないよう、ユーザー空間との境界で終了する。
pub fn finish_close_request() {
    if let Some(start) = trial_start(current()) {
        let budget = tasks()[current()].call.unwrap().trial_budget;
        if crate::timer::ticks().wrapping_sub(start) >= budget && !tasks()[current()].leaving() {
            reply(br#"{"error":"timeout"}"#);
        }
    }
    let task = &tasks()[current()];
    if task.leaving() {
        exit_thread();
        exit(task.ending.0, task.ending.1);
    }
}

pub fn redraw() {
    if at_home() {
        system_ui::draw_home();
    } else if !confirming() {
        desktop::draw();
    }
}

// 動いているアプリのタスクの番号。どのスレッドでも、最初のスレッドのものを返す
pub fn current() -> usize {
    lock::with(|| unsafe { CURRENT_APP[cores::index()] })
}

// 動いているタスクの番号
fn thread() -> usize {
    lock::with(|| unsafe { CURRENT[cores::index()] })
}

// 動いているタスクのアプリ（launcher の何番目か）
pub fn current_app() -> usize {
    tasks()[current()].app
}

pub fn app(task: usize) -> usize {
    tasks()[task].app
}

// デスクトップの上に確認を出し、ユーザーが答えるまで呼び出し元を休ませる。
pub fn confirm(question: &[u8]) -> bool {
    ask(question, false)
}

// 許されたら、release_screen まで画面を占めたまま、更新の進み具合を出す
pub fn confirm_and_hold(question: &[u8]) -> bool {
    ask(question, true)
}

pub fn release_screen() {
    unsafe { CONFIRMATION = Confirmation::Closed };
    keyboard::clear();
    desktop::clear_clicks();
    redraw();
}

fn ask(question: &[u8], hold: bool) -> bool {
    let task = current();
    if task == HOME || task != unsafe { FOREGROUND } || tasks()[task].close_requested {
        return false;
    }
    let app = current_app();
    if app == usize::MAX {
        return false;
    }
    keyboard::clear();
    desktop::clear_clicks();
    if desktop::end_fullscreen() {
        redraw();
    }
    system_ui::draw_confirmation(crate::launcher::name(app), question);
    unsafe { CONFIRMATION = Confirmation::Asking { hold } };
    tasks()[task].waiting = true;
    schedule();
    tasks()[task].confirmed
}

// 確認の画面が出ている
pub fn confirming() -> bool {
    unsafe { CONFIRMATION != Confirmation::Closed }
}

// 許された更新を書き込んでいる
pub fn holding() -> bool {
    unsafe { CONFIRMATION == Confirmation::Holding }
}

pub fn answer_confirmation(allowed: bool) {
    if !confirming() || holding() {
        return;
    }
    finish_confirmation(allowed);
    if holding() {
        system_ui::draw_update(crate::launcher::name(tasks()[foreground()].app));
    } else {
        desktop::draw();
    }
}

fn finish_confirmation(allowed: bool) {
    let Confirmation::Asking { hold } = (unsafe { CONFIRMATION }) else { return };
    let task = unsafe { FOREGROUND };
    unsafe { CONFIRMATION = if allowed && hold { Confirmation::Holding } else { Confirmation::Closed } };
    keyboard::clear();
    desktop::clear_clicks();
    tasks()[task].confirmed = allowed;
    tasks()[task].waiting = false;
}

// アプリの最初のスレッドが動いている
pub fn is_first_thread() -> bool {
    thread() == current()
}

// 動いているタスクが使える権限
pub fn permissions() -> u8 {
    tasks()[current()].permissions
}

// 動いているタスクの権限を keep にあるものだけにする。減らすだけで、戻せない
pub fn drop_permissions(keep: u8) {
    tasks()[current()].permissions &= keep;
}

// 持っていない権限を使おうとしたタスクを止める。呼んだタスクには、呼び出しの失敗として返る
pub fn deny() -> ! {
    exit(user::KILLED, None)
}

// 前にいるタスクだけがキーを受け取れる。スタートメニューか右クリックのメニューを開いている間は、ホーム（カーネル）が受け取る
pub fn pop_key() -> Option<u8> {
    let reader = embed::key_reader(unsafe { FOREGROUND });
    if current() == reader { keyboard::pop() } else { None }
}

// サービスは画面を持たない
pub fn has_screen() -> bool {
    matches!(tasks()[current()].kind, Kind::Home | Kind::App)
}

// 完成前のフレームは、切り替え時に保存する画面とは別のバッファに描く。
pub fn canvas() -> Option<usize> {
    let current = current();
    let task = &tasks()[current];
    if task.drawing_frame {
        Some(task.frame_buffer)
    } else {
        screen(current)
    }
}

pub fn canvas_changed() {
    let task = current();
    if task != HOME && !tasks()[task].drawing_frame {
        desktop::invalidate(task, desktop::app_pixels());
    }
}

pub fn begin_frame() -> bool {
    let task = &mut tasks()[current()];
    if (task.drawing_frame && !task.direct()) || !is_app(current()) {
        return false;
    }
    if task.frame_buffer == 0 {
        let Some(buffer) = memory::alloc_contiguous(frame_pages()) else {
            return false;
        };
        task.frame_buffer = buffer;
    }
    graphics::clear_buffer(task.frame_buffer, graphics::TOP_ROWS);
    task.text_y = syscall::TEXT_TOP;
    task.drawing_frame = true;
    true
}

pub fn present_frame() -> bool {
    let current = current();
    let task = &mut tasks()[current];
    if !task.drawing_frame {
        return false;
    }
    let Some(screen) = screen(current) else { return false };
    graphics::copy_buffer(task.frame_buffer, screen, graphics::TOP_ROWS);
    desktop::invalidate(current, desktop::app_pixels());
    task.drawing_frame = task.direct();
    true
}

// フレームのバッファをアプリの番地 user::SURFACE_BASE に写して、アプリが画素を直接書けるようにする。
// これ以降は描画のシステムコールもこのバッファに描き、present するまで画面には出ない
pub fn surface() -> bool {
    if !is_app(current()) && parent_of(current()).is_none() {
        return false;
    }
    let task = &mut tasks()[current()];
    if task.direct() {
        return true;
    }
    if task.surface != 0 {
        unmap(user::SURFACE_BASE, task.surface_pages); // 画面の大きさが変わる前のバッファ
        task.surface = 0;
    }
    if task.frame_buffer == 0 {
        let Some(buffer) = memory::alloc_contiguous(frame_pages()) else {
            return false;
        };
        task.frame_buffer = buffer;
    }
    graphics::clear_buffer(task.frame_buffer, 0);
    user::map_surface(task.space, task.frame_buffer, frame_pages());
    task.surface = task.frame_buffer;
    task.surface_pages = frame_pages();
    task.drawing_frame = true;
    true
}

// アプリが描ける範囲の (x, y) から w × h 画素を画面に出す。数は画素数（倍率を掛けない）。
// surface で借りていないか、借りた後に画面の大きさが変わっていたら false
pub fn present(x: usize, y: usize, w: usize, h: usize) -> bool {
    let current = current();
    let task = &tasks()[current];
    if !task.direct() {
        return false;
    }
    if let Some(parent) = parent_of(current) {
        embed::present_child(current, task.frame_buffer, graphics::Rect::new(x, y, w, h));
        desktop::present(parent);
        return true;
    }
    embed::present_parent(current, task.frame_buffer, graphics::Rect::new(x, y, w, h));
    desktop::invalidate(current, graphics::Rect::new(x, y.saturating_add(graphics::px(graphics::TOP_ROWS)), w, h));
    desktop::present(current);
    true
}

// アプリが直接描いているバッファ（surface で借りていなければ None）
pub fn direct_buffer(task: usize) -> Option<usize> {
    let task = &tasks()[task];
    (task.used && task.direct()).then_some(task.frame_buffer)
}

pub fn space() -> usize {
    tasks()[current()].space
}

// 動いているアプリの先頭から、ほかのタスクと共有している読み取り専用の大きさ
pub fn shared() -> usize {
    tasks()[current()].shared
}

// 試験は権限のないサービスで一度だけ開始できる。終了まで解除も延長もできない。
pub fn begin_trial() -> bool {
    let id = current();
    if permissions() != 0 || tasks()[id].threaded || !is_first_thread() || resident_pages() > TRIAL_LIMIT / memory::PAGE_SIZE {
        return false;
    }
    let Some(call) = tasks()[id].call.as_mut() else { return false };
    if call.trial_start.is_some() {
        return false;
    }
    call.trial_start = Some(crate::timer::ticks());
    true
}

const TRIAL_LIMIT: usize = 32 << 20;

// HOME からの呼び出しは、起動時に署名を確かめたホストだけ。
pub fn driver_cancelled()->bool{
    let caller=current();
    tasks().iter().any(|t|t.used && t.leaving() && t.call.is_some_and(|c|c.driver && c.caller==caller))
}

pub fn driver_operation(args: [u64;6]) -> Option<u64> {
    let task = current();
    let call = tasks()[task].call.as_mut().filter(|c|c.driver && c.trial_start.is_some())?;
    call.operation = Some(args);
    let caller = call.caller;
    tasks()[task].waiting = true;
    tasks()[caller].waiting = false;
    schedule();
    finish_close_request();
    tasks()[task].result.take()
}

pub fn trial_start(task: usize) -> Option<u64> {
    tasks()[task].call?.trial_start
}

pub fn resident_limit(task: usize) -> usize {
    if trial_start(task).is_some() { TRIAL_LIMIT } else { user::RESIDENT_MAX }
}

pub fn heap_end() -> &'static mut usize {
    &mut tasks()[current()].heap_end
}

pub fn space_of(task: usize) -> usize {
    tasks()[task].space
}

// 動いているタスクが持っているページ（ヒープ + 予約のうちさわったもの）の数
pub fn resident_pages() -> usize {
    let current = current();
    (tasks()[current].heap_end - user::HEAP_BASE) / memory::PAGE_SIZE + reserve::resident(current)
}

// task の予約のメモリの addr に、カーネルが書くためのページを渡す。上限や物理メモリで渡せなければ、
// 使い捨てのページを写して task を doomed にする（システムコールを終わらせてから終わらせる）。どうしても写せなければ false
fn fill_for_kernel(task: usize, addr: usize) -> bool {
    let heap = (tasks()[task].heap_end - user::HEAP_BASE) / memory::PAGE_SIZE;
    if !tasks()[task].doomed && reserve::contains(task, addr) {
        if let reserve::Fill::Mapped = reserve::fill(task, addr, heap, resident_limit(task) / memory::PAGE_SIZE) {
            return true;
        }
    }
    memory::urgent(|| {
        if tasks()[task].scratch == 0 {
            tasks()[task].scratch = memory::alloc().unwrap_or(0);
        }
        let scratch = tasks()[task].scratch;
        if scratch == 0 || !reserve::fill_scratch(task, addr, scratch) {
            return false;
        }
        tasks()[task].doomed = true;
        true
    })
}

// space のアプリの、最初のスレッドのタスク
fn app_of(space: usize) -> Option<usize> {
    (1..tasks().len()).find(|&t| tasks()[t].used && tasks()[t].kind != Kind::Thread && tasks()[t].space == space)
}

// space のアプリの予約のメモリの virt に、まだページがなければ渡す（別のアプリの返事を書き込むとき用）。渡せなければ false
pub fn fill_reserved(space: usize, virt: usize) -> bool {
    let Some(task) = app_of(space) else { return false };
    reserve::contains(task, virt) && fill_for_kernel(task, virt)
}

// space の virt が、予約のメモリの中にある（さわれば、ページが渡される）
pub fn in_reservation(space: usize, virt: usize) -> bool {
    app_of(space).is_some_and(|task| reserve::contains(task, virt))
}

// 予約のメモリへのページフォルトを受ける。予約の外なら None、ページを渡せたら Some(true)、渡せなければ Some(false)（アプリは終わらせる）
// kernel: システムコールの中（Ring 0）で起きた。システムコールが持っているものを置き去りにしないよう、終わらせずに続けさせる
pub fn demand_page(addr: usize, kernel: bool) -> Option<bool> {
    let current = current();
    let task = &tasks()[current];
    let cr3: usize;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    if current == HOME || !task.used || cr3 != task.space {
        return None;
    }
    if paging::is_mapped(task.space, addr) {
        return Some(true); // 同じアプリの別のスレッドが、先にさわった
    }
    // システムコールの途中で、別のスレッドがバッファを手放していたら、予約の外でも使い捨てのページを渡す
    let taken = kernel && task.threaded && paging::user_address(addr);
    if !reserve::contains(current, addr) && !taken {
        return None;
    }
    if kernel {
        return fill_for_kernel(current, addr).then_some(true);
    }
    let heap = (task.heap_end - user::HEAP_BASE) / memory::PAGE_SIZE;
    match reserve::fill(current, addr, heap, resident_limit(current) / memory::PAGE_SIZE) {
        reserve::Fill::Mapped => Some(true),
        reserve::Fill::OutOfMemory => {
            if trial_start(current).is_some() && resident_pages() >= TRIAL_LIMIT / memory::PAGE_SIZE {
                reply(br#"{"error":"memory limit"}"#);
            }
            log_out_of_memory(task.app);
            Some(false)
        }
    }
}

fn log_out_of_memory(app: usize) {
    use crate::log::Part;
    crate::log::line(&[Part::Text(b"out of memory "), Part::Text(crate::launcher::name(app))]);
}

// システムコールから戻る前に呼ぶ。メモリが足りなくなったタスクは、ここで終わらせる
pub fn exit_if_doomed() {
    let current = current();
    if tasks()[current].doomed {
        log_out_of_memory(tasks()[current].app);
        exit(user::KILLED, None);
    }
}

// メモリが足りなくなって、終わるところ
pub fn doomed() -> bool {
    tasks()[current()].doomed
}

pub fn text_y() -> &'static mut usize {
    &mut tasks()[current()].text_y
}

// タスクマネージャーに見せる、動いているタスクの様子
pub struct Info {
    pub task: usize,
    pub app: usize,               // launcher の何番目か
    pub service: bool,
    pub foreground: bool,
    pub waiting: bool,            // 呼んだコネクタの返事を待っている
    pub caller: Option<usize>,    // サービスを呼んだタスク
    pub heap: usize,              // ヒープの大きさ（byte）
    pub permissions: u8,          // アプリが宣言した権限（user::DECLARED の分）
}

// 動いているアプリとサービス（ホームとカーネルの仕事は除く）
pub fn list() -> impl Iterator<Item = Info> {
    (1..tasks().len()).filter(|&t| tasks()[t].used && !matches!(tasks()[t].kind, Kind::Worker | Kind::Idle | Kind::Thread)).map(|t| {
        let task = &tasks()[t];
        Info {
            task: t,
            app: task.app,
            service: task.kind == Kind::Service,
            foreground: t == unsafe { FOREGROUND },
            waiting: task.waiting,
            caller: task.call.map(|call| call.caller).or_else(|| parent_of(t)),
            heap: task.heap_end - user::HEAP_BASE + reserve::resident(t) * memory::PAGE_SIZE,
            permissions: task.permissions & user::DECLARED,
        }
    })
}

// 動いているアプリ（タスク番号、launcher の番号、前にいるか）
pub fn apps() -> impl Iterator<Item = (usize, usize, bool)> {
    (1..tasks().len())
        .filter(|&t| is_app(t) && t != unsafe { DESKTOP }) // タスクバーには出さない
        .map(|t| (t, tasks()[t].app, t == foreground()))
}

// 今のスタックの位置を old に保存して、new のスタックに乗り換える。
// new のタスクが前に switch_stack を呼んだところから続きが動く
#[unsafe(naked)]
extern "C" fn switch_stack(old: *mut usize, new: usize) {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!(
        "mov eax, [esp+4]", "mov edx, [esp+8]",
        "push ebp", "push ebx", "push esi", "push edi",
        "mov [eax], esp", "mov esp, edx",
        "pop edi", "pop esi", "pop ebx", "pop ebp", "ret",
    );
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
        "ret",
    )
}

// top のスタックに移って run を呼び、元のスタックに戻る
pub fn on_stack(top: usize, run: extern "C" fn()) {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!(
            "mov rax, rsp", "mov rsp, {top}", "push rax", "sub rsp, 8",
            "call {run}",
            "add rsp, 8", "pop rsp",
            top = in(reg) top, run = in(reg) run, out("rax") _, clobber_abi("C"),
        );
        #[cfg(target_arch = "x86")]
        core::arch::asm!(
            "mov eax, esp", "mov esp, {top}", "push eax", "sub esp, 12",
            "call {run}",
            "add esp, 12", "pop esp",
            top = in(reg) top, run = in(reg) run, out("eax") _, clobber_abi("C"),
        );
    }
}
