bits 16
org 0x8000                                          ; stage2のメモリ位置
default abs                                         ; 64bit のコードでも、メモリは番地そのままで指す

start:
    jmp near boot                                   ; boot.asm はここに飛んでくる
    align 4
bits 64
    jmp near change_mode                            ; 0x8004: カーネルが画面のモードを変えるときに呼ぶ（kernel/src/display.rs の CHANGE_MODE）
bits 16

boot:
    xor ax, ax
    mov ds, ax                                      ; データセグメント
    mov es, ax                                      ; エクストラセグメント
    cld                                             ; 方向フラグを++側にする（lodsbで前から読む）

    mov ax, BOOT_SECTORS - 1                        ; 起動USBを識別するID（shared/remote_update.rs の BOOT_ID_ADDR）
    mov bx, 0xA000
    mov cx, 1
    call read_sectors

    ; インストーラーで起動する印があれば、カーネルの代わりにインストーラーを読む
    mov ax, INSTALL_FLAG_LBA
    mov bx, load_buffer >> 4
    mov es, bx
    xor bx, bx
    mov cx, 1
    call read_sectors                               ; es は読んだ分だけ進むので、戻してから見る
    mov bx, load_buffer >> 4
    mov es, bx
    cmp dword [es:0], 'KNGY'
    jne .kernel
    cmp dword [es:4], 'INST'
    jne .kernel
    mov word [kernel_lba], INSTALLER_LBA
    mov word [kernel_max], INSTALL_FLAG_LBA - INSTALLER_LBA
.kernel:
    xor ax, ax
    mov es, ax

    call enable_a20
    call load_kernel

%ifndef QEMU_WIDTH
    ; モニタの推奨解像度を EDID から読む
    mov ax, 0x4F15
    mov bl, 0x01                                    ; EDID を読む
    xor cx, cx
    xor dx, dx
    mov di, edid
    int 0x10
    cmp ax, 0x004F
    jne .ask_panel
    cmp dword [edid], 0xFFFFFF00                    ; EDID は 00 FF FF FF FF FF FF 00 で始まる
    jne .ask_panel
    cmp dword [edid + 4], 0x00FFFFFF
    jne .ask_panel
    mov al, [edid + 0x3A]                           ; 幅 = 0x3A の上位4bit << 8 | 0x38
    and ax, 0xF0
    shl ax, 4
    mov al, [edid + 0x38]
    mov bx, ax
    mov al, [edid + 0x3D]                           ; 高さ = 0x3D の上位4bit << 8 | 0x3B
    and ax, 0xF0
    shl ax, 4
    mov al, [edid + 0x3B]
    test bx, bx
    jz .ask_panel
    test ax, ax
    jz .ask_panel
    jmp .known_size

    ; 内蔵の液晶は EDID を読めないことがある。BIOS に液晶の大きさを聞く（VBE/FP）
.ask_panel:
    mov dword [edid], 0
    mov ax, 0x4F11
    mov bl, 0x01                                    ; 液晶の情報を読む
    xor cx, cx
    xor dx, dx
    mov di, edid
    int 0x10
    cmp ax, 0x004F
    jne .find_mode
    mov bx, [edid]                                  ; 幅
    mov ax, [edid + 2]                              ; 高さ
    cmp bx, 640
    jb .find_mode
    cmp ax, 480
    jb .find_mode

.known_size:
    mov [want_width], bx
    mov [want_height], ax
    mov [max_width], bx
    mov [max_height], ax
%endif

    ; VBE のモード一覧から、32bit 色で推奨解像度（分からなければ 640x480）に収まる一番大きいモードを選ぶ
.find_mode:
    mov word [mode_count], 0
    mov dword [vbe_info], 'VBE2'
    mov ax, 0x4F00
    mov di, vbe_info
    int 0x10
    cmp ax, 0x004F
    jne vbe_error
    lfs si, [vbe_info + 0x0E]                       ; モード一覧の場所（fs:si）

.next_mode:
    mov cx, [fs:si]
    add si, 2
    cmp cx, 0xFFFF                                  ; 0xFFFF で一覧の終わり
    je .set_mode
    push fs
    push si
    push cx
    mov ax, 0x4F01
    mov di, mode_info
    int 0x10
    pop cx
    pop si
    pop fs
    cmp ax, 0x004F
    jne .next_mode
    mov al, [mode_info]                             ; bit0 = 使える、bit7 = リニアフレームバッファ
    and al, 0x81
    cmp al, 0x81
    jne .next_mode
    cmp byte [mode_info + 0x19], 32                 ; 1画素 32bit
    jne .next_mode
    cmp byte [mode_info + 0x20], 16                 ; 赤が bit16〜、青が bit0〜（0x00RRGGBB）
    jne .next_mode
    cmp byte [mode_info + 0x24], 0
    jne .next_mode
    mov ax, [mode_info + 0x12]                      ; 幅
    cmp ax, [max_width]
    ja .next_mode
    mov dx, [mode_info + 0x14]                      ; 高さ
    cmp dx, [max_height]
    ja .next_mode

    ; 後から切り替えられるように、使えるモードは全部控えておく
    mov di, [mode_count]
%ifdef QEMU_WIDTH
    cmp di, mode_max - 1                             ; QEMU のネイティブモード用に1行空ける
%else
    cmp di, mode_max
%endif
    jae .compare
    imul di, di, 12                                 ; 1行 = 番号(2byte) + 幅(2) + 高さ(2) + 1行のバイト数(2) + フレームバッファの番地(4)
    mov [mode_table + di], cx
    mov [mode_table + di + 2], ax
    mov [mode_table + di + 4], dx
    mov bx, [mode_info + 0x10]
    mov [mode_table + di + 6], bx
    mov ebx, [mode_info + 0x28]
    mov [mode_table + di + 8], ebx
    inc word [mode_count]

.compare:
    cmp ax, [want_width]
    ja .next_mode
    cmp dx, [want_height]
    ja .next_mode
    mul dx                                          ; dx:ax = 幅 × 高さ
    cmp dx, [best_area + 2]
    jb .next_mode
    ja .better
    cmp ax, [best_area]
    jbe .next_mode
.better:
    mov [best_area], ax
    mov [best_area + 2], dx
    mov [best_mode], cx
    jmp .next_mode

.set_mode:
    mov cx, [best_mode]
    test cx, cx
    jz vbe_error                                    ; 使えるモードがない
    mov ax, 0x4F01
    mov di, mode_info
    int 0x10
    mov eax, [mode_info + 0x28]                     ; フレームバッファの物理アドレス
    mov [fb_addr], eax
    mov ax, [mode_info + 0x10]                      ; 1行のバイト数
    mov [fb_pitch], ax
    mov ax, [mode_info + 0x12]                      ; 幅
    mov [fb_width], ax
    mov ax, [mode_info + 0x14]                      ; 高さ
    mov [fb_height], ax

    ; リニアフレームバッファ: 画面全体が1本の連続したメモリとして見える。
    ; PhysBasePtr + y × 1行のバイト数 + x × 4 に 0x00RRGGBB を書けば、その位置の点に色が付く
    mov ax, 0x4F02                                  ; VBEのモード設定
    mov bx, cx
    or bx, 0x4000                                   ; リニアフレームバッファ
    int 0x10
    cmp ax, 0x004F
    jne vbe_error

%ifdef QEMU_WIDTH
    call set_qemu_mode
    cmp ax, 0x004F
    jne .read_memory_map
    mov word [fb_width], QEMU_WIDTH
    mov word [fb_height], QEMU_HEIGHT
    mov word [fb_pitch], QEMU_WIDTH * 4
    mov di, [mode_count]
    imul di, di, 12
    mov word [mode_table + di], qemu_mode
    mov dword [mode_table + di + 2], (QEMU_HEIGHT << 16) | QEMU_WIDTH
    mov word [mode_table + di + 6], QEMU_WIDTH * 4
    mov eax, [fb_addr]
    mov [mode_table + di + 8], eax
    inc word [mode_count]
.read_memory_map:
%endif

    ; BIOS に、どこにメモリがあるかの一覧（E820）をもらう。カーネルが読んで、貸し出せるメモリを決める
    ;   1行 = 開始番地(8byte) + 大きさ(8byte) + 種類(4byte, 1なら使ってよい) + 拡張(4byte)
    xor ebx, ebx                                    ; 0 = 最初の行から
    mov di, e820_table
    xor bp, bp                                      ; 行数
.e820_next:
    mov eax, 0xE820
    mov edx, 0x534D4150                             ; 'SMAP'（お約束の値）
    mov ecx, 24                                     ; 1行の大きさ
    mov dword [di + 20], 1                          ; 拡張の欄を「有効」にしておく（書いてくれないBIOSもあるため）
    int 0x15
    jc .e820_done                                   ; CF=1 なら終わり（または非対応）
    cmp eax, 0x534D4150
    jne .e820_done
    add di, 24
    inc bp
    cmp bp, e820_max
    jae .e820_done
    test ebx, ebx                                   ; ebx = 0 なら最後の行だった
    jnz .e820_next
.e820_done:
    mov [e820_count], bp
    ; UEFI のローダーが書く欄（RSDP の場所・起動したパーティション・UEFI の印）を 0 にする。RSDP はカーネルが BIOS の領域から探す
    xor eax, eax
    mov di, rsdp_addr
    mov cx, 9
    cld
    rep stosd

    cli
    lgdt [gdt_descriptor]                           ; GDTの場所と大きさをCPUに伝える
    mov eax, cr0                                    ; cr0の値を取得する
    or eax, 1                                       ; eaxの最下位ビットを1にする（最下位ビットはプロテクトモードの判定）
    mov cr0, eax                                    ; 変更したeaxをcr0に入れる
    jmp dword 0x08:protected_mode                   ; csに0x08を入れて32bitモードに切り替える

; 1MB より上のメモリを使えるようにする
enable_a20:
    mov ax, 0x2401          ; A20ゲートを有効にする
    int 0x15
    jnc .done               ; 成功ならFast A20は飛ばす

    in  al, 0x92            ; ダメならFast A20
    or  al, 0x02            ; bit1 = A20を有効にする
    and al, 0xFE            ; bit0 = リセットなので必ず0にする
    out 0x92, al
.done:
    ret

; kernel をディスクから KERNEL_ADDR に読み込む。
; BIOS は 1MB より上に読めないので、load_buffer に読んでは写す
load_kernel:
    mov ax, [kernel_lba]
    mov cx, 1
    call .read                                      ; 先頭のセクタの見出しに、大きさが書いてある（kernel/kernel.ld）
    mov ax, load_buffer >> 4
    mov es, ax
    cmp dword [es:0], KERNEL_MAGIC
    jne kernel_error
    mov ecx, [es:4]
    add ecx, 511
    shr ecx, 9                                      ; ecx = セクタ数
    movzx edx, word [kernel_max]
    cmp ecx, edx
    ja kernel_error

    mov ax, [kernel_lba]
    mov edi, KERNEL_ADDR
.next:
    push cx                                         ; 残りのセクタ数
    cmp cx, LOAD_RUN
    jbe .run
    mov cx, LOAD_RUN
.run:
    push ax
    push cx
    call .read
    pop cx
    call copy_high
    pop ax
    add ax, cx
    mov dx, cx
    pop cx
    sub cx, dx
    jnz .next
    xor ax, ax
    mov es, ax
    ret

; ax から cx セクタを load_buffer に読む
.read:
    push edi
    mov bx, load_buffer >> 4
    mov es, bx
    xor bx, bx
    call read_sectors
    pop edi
    ret

; load_buffer の cx セクタを edi に写して、edi を進める。
; 一瞬だけプロテクトモードに入って ds・es の範囲を 4GB に広げると、リアルモードに戻っても 1MB より上を指せる
copy_high:
    push ax
    push cx
    cli
    lgdt [gdt_descriptor]
    mov eax, cr0
    or al, 1
    mov cr0, eax
    jmp short .protected
.protected:
    mov bx, 0x10
    mov ds, bx
    mov es, bx
    and al, 0xFE
    mov cr0, eax
    jmp short .real
.real:
    xor bx, bx
    mov ds, bx
    mov es, bx
    movzx ecx, cx
    shl ecx, 7                                      ; 512byte = 4byte × 128
    mov esi, load_buffer
    a32 rep movsd
    sti
    pop cx
    pop ax
    ret

kernel_error:
    mov si, msg_kernel_error
    jmp print_error

vbe_error:
    mov si, msg_vbe_error                           ; まだテキストモードなので文字で知らせる
print_error:
    xor ax, ax
    mov ds, ax
    mov ah, 0x0E                                    ; 0x0E = 1文字表示してカーソルを進める
    xor bh, bh
.print:
    lodsb
    test al, al
    jz halt
    int 0x10
    jmp .print

halt:
    cli
.loop:
    hlt                                             ; CPUを停止
    jmp .loop                                       ; 無限ループ

; KERNEL_LBA と BOOT_SECTORS は dev.sh から -D で渡す
read_sectors equ 0x7C5F                             ; boot.asm の読み込み。ax = LBA、cx = セクタ数、es:bx = 読み込み先
INSTALLER_LBA equ BOOT_SECTORS / 2                  ; shared/remote_update.rs の INSTALLER_LBA
INSTALL_FLAG_LBA equ BOOT_SECTORS - 2               ; shared/remote_update.rs の INSTALL_FLAG_LBA
kernel_lba dw KERNEL_LBA                            ; 読むもの（カーネルかインストーラー）の位置と、置ける大きさ
kernel_max dw INSTALLER_LBA - KERNEL_LBA
load_buffer equ 0x20000
LOAD_RUN equ 64                                     ; 一度に写すセクタ数（32KB）
KERNEL_ADDR equ 0x200000                            ; kernel/kernel.ld と同じにする
KERNEL_MAGIC equ 0x59474E4B                         ; "KNGY"
BOOT_MAP equ 16                                     ; 起動直後に使えるようにするメモリ（2MB 単位）。kernel と .bss が入ること

; カーネルに渡す画面の情報（kernel/src/graphics.rs の Mode と同じ並び）
fb_addr equ 0x600                                   ; equは数値に名前をつける
e820_count equ 0x0FF8                               ; E820 の行数（カーネルの memory.rs と同じにする）
e820_table equ 0x1000                               ; E820 の一覧
e820_max equ 64

fb_pitch equ 0x604
fb_width equ 0x606
fb_height equ 0x608
rsdp_addr equ 0x610                                 ; RSDP の場所（kernel/src/acpi/mod.rs の RSDP_ADDR）
                                                    ; 0x618〜0x62F: UEFI で GPT のパーティションから起動したときの、開始位置と GUID（kernel/src/disk.rs の BOOT_PARTITION）
                                                    ; 0x630: UEFI で起動したら 1（kernel/src/disk.rs の FIRMWARE）

kernel_stack equ 0x7000                             ; カーネルのスタック（ここから下に伸びる）。ブートコードと同じページに置くと、QEMU では書き込みのたびに遅くなる
real_stack equ 0x9000                               ; change_mode がリアルモードの間に使うスタック（ここから下に伸びる）
mode_info equ 0x9000                                ; VBE のモード情報（256byte）
vbe_info equ 0x9100                                 ; VBE の情報（512byte）。+0x12 はカーネルも読む（kernel/src/display.rs の VIDEO_MEMORY）
edid equ 0x9300                                     ; モニタの情報（128byte）

; カーネルに渡す、選べるモードの一覧（kernel/src/display.rs の MODE_COUNT / MODE_TABLE と同じにする）
mode_count equ 0x9400
mode_table equ 0x9404
mode_max equ 64

%ifdef QEMU_WIDTH
qemu_mode equ 0xFFFE                                ; kernel/src/display.rs の QEMU_NATIVE
want_width dw QEMU_WIDTH                             ; 起動するときの解像度の上限
want_height dw QEMU_HEIGHT
max_width dw QEMU_WIDTH                              ; 後から選べる解像度の上限
max_height dw QEMU_HEIGHT
%else
want_width dw 640
want_height dw 480
max_width dw 0xFFFF
max_height dw 0xFFFF
%endif
best_mode dw 0
best_area dd 0
msg_kernel_error db 'kernel not found', 0
msg_vbe_error db 'No 32-bit VBE mode', 0

gdt_start:
    dq 0
    dq 0x00CF9A000000FFFF                           ; 0x08
    dq 0x00CF92000000FFFF                           ; 0x10 (16進数なので8byte進んだ状態)
    dq 0x00AF9A000000FFFF                           ; 0x18
    dq 0x00009A000000FFFF                           ; 0x20: 16bit のコード（change_mode がリアルモードに戻る途中で使う）
    dq 0x000092000000FFFF                           ; 0x28: 16bit のデータ
gdt_end:

gdt_descriptor:
    dw gdt_end - gdt_start - 1
    dq gdt_start                                    ; 64bit の lgdt は番地を 8byte 読む

bits 32
protected_mode:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov esp, kernel_stack

    mov edi, 0x10000
    mov ecx, 4096
    xor eax, eax
    cld
    
    ; stosd = 4byte書き込み
    rep stosd                                       ; ediが指すアドレスから16KB分 eaxの値(0)で埋める

    ; 最初の BOOT_MAP × 2MB を、同じ番地のまま見えるようにする
    mov edi, 0x12000
    mov eax, 0x83
    mov ecx, BOOT_MAP
.map:
    mov [edi], eax
    add edi, 8
    add eax, 0x200000
    loop .map

%ifdef KINGY_X86
    ; PAE の PDPT では R/W と U/S は予約ビット
    mov dword [0x11000], 0x12001
    mov eax, cr4
    or eax, 1 << 5
    mov cr4, eax
    mov eax, 0x11000
    mov cr3, eax
    mov eax, cr0
    or eax, 1 << 31
    mov cr0, eax
    call [KERNEL_ADDR + 8]
%else
    mov dword [0x10000], 0x11003
    mov dword [0x11000], 0x12003

    mov eax, [fb_addr]
    mov ebx, eax
    shr ebx, 30                                     ; ビットを右に30bitずらす
    mov dword [0x11000 + ebx*8], 0x13003
    mov ebx, eax
    shr ebx, 21
    and ebx, 0x1FF
    and eax, 0xFFE00000
    or eax, 0x93
    mov [0x13000 + ebx*8], eax
    add eax, 0x200000
    mov [0x13008 + ebx*8], eax

    mov eax, 0x10000
    mov cr3, eax

    mov eax, cr4
    or eax, 1 << 5
    mov cr4, eax
    mov ecx, 0xC0000080
    rdmsr
    or eax, 1 << 8
    wrmsr
    mov eax, cr0
    or eax, 1 << 31
    mov cr0, eax
    jmp 0x18:long_mode

bits 64
long_mode:
    mov rsp, kernel_stack
    mov eax, [KERNEL_ADDR + 8]
    jmp rax
%endif

; ---- ここから下は、起動した後にカーネルから呼ばれる ----

; 画面のモードを rdi（VBE のモード番号）に変える。成功なら rax = 0x004F
; BIOS を呼ぶためにリアルモードまで降りて、終わったら 64bit に戻る。割り込みを止めた状態で呼ぶ。
; 割り込みの番号（PIC）とタイマーは BIOS 用に変えたまま戻るので、カーネルが設定し直す
change_mode:
%ifdef KINGY_X86
    mov ax, [esp+4]
    mov [new_mode], ax
    pushad
    mov [saved_rsp], esp
    mov eax, cr3
    mov [saved_cr3], eax
    sgdt [saved_gdt]
    sidt [saved_idt]
    lgdt [gdt_descriptor]
%else
    push rbx                                        ; 呼び出し元が残してほしいレジスタ（64bit をやめると上半分が消える）
    push rbp
    push r12
    push r13
    push r14
    push r15
    mov [saved_rsp], rsp
    mov [new_mode], di
    mov rax, cr3
    mov [saved_cr3], rax
    sgdt [saved_gdt]
    sidt [saved_idt]
    mov [saved_cs], cs
    mov [saved_ss], ss
    lgdt [gdt_descriptor]
    push 0x08                                       ; 32bit のコードへ
    push .compat
    retfq

bits 32
%endif
.compat:
    mov eax, cr0
    and eax, 0x7FFFFFFF                             ; ページングをやめる（ここは番地がそのままなので動き続ける）
    mov cr0, eax
%ifndef KINGY_X86
    mov ecx, 0xC0000080
    rdmsr
    and eax, ~(1 << 8)                              ; 64bit モードをやめる
    wrmsr
%endif
    jmp 0x20:.protected16                           ; 16bit のコードへ

bits 16
.protected16:
    mov ax, 0x28                                    ; 16bit のデータ
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    lidt [bios_idt]
    mov eax, cr0
    and al, 0xFE                                    ; プロテクトモードをやめる
    mov cr0, eax
    jmp 0x0000:.real

.real:
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, real_stack

    ; BIOS は時間を計るのにタイマーの割り込みを使うことがあるので、
    ; 割り込みの番号とタイマーの速さを、BIOS が動いていたときの形に戻す
    mov al, 0x11
    out 0x20, al
    out 0xA0, al
    mov al, 0x08                                    ; IRQ0〜7 → int 0x08〜
    out 0x21, al
    mov al, 0x70                                    ; IRQ8〜15 → int 0x70〜
    out 0xA1, al
    mov al, 0x04
    out 0x21, al
    mov al, 0x02
    out 0xA1, al
    mov al, 0x01
    out 0x21, al
    out 0xA1, al
    mov al, 0xFE                                    ; タイマー（IRQ0）だけ通す
    out 0x21, al
    mov al, 0xFF
    out 0xA1, al
    mov al, 0x36
    out 0x43, al
    xor al, al                                      ; 0 = 65536 回に1回（1秒に約18回）
    out 0x40, al
    out 0x40, al
    sti

%ifdef QEMU_WIDTH
    cmp word [new_mode], qemu_mode
    jne .bios_mode
    call set_qemu_mode
    jmp .mode_done
.bios_mode:
%endif
    mov ax, 0x4F02                                  ; VBEのモード設定
    mov bx, [new_mode]
    or bx, 0x4000                                   ; リニアフレームバッファ
    int 0x10

.mode_done:
    cli
    cld
    xor bx, bx
    mov ds, bx
    mov [result], ax

    lgdt [gdt_descriptor]
    mov eax, cr0
    or al, 1
    mov cr0, eax
    jmp dword 0x08:.protected32

bits 32
.protected32:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov eax, cr4
    or eax, 1 << 5
    mov cr4, eax
    mov eax, [saved_cr3]                            ; カーネルのページングの表に戻す（4GB より下にある）
    mov cr3, eax
%ifdef KINGY_X86
    mov eax, cr0
    or eax, 1 << 31
    mov cr0, eax
    lgdt [saved_gdt]
    lidt [saved_idt]
    mov esp, [saved_rsp]
    popad
    movzx eax, word [result]
    xor edx, edx
    ret
%else
    mov ecx, 0xC0000080
    rdmsr
    or eax, 1 << 8
    wrmsr
    mov eax, cr0
    or eax, 1 << 31
    mov cr0, eax
    jmp 0x18:.long

bits 64
.long:
    lgdt [saved_gdt]
    lidt [saved_idt]
    mov ax, [saved_ss]
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor eax, eax
    mov fs, ax
    mov gs, ax
    mov rsp, [saved_rsp]
    movzx eax, word [saved_cs]                      ; CS は retfq で入れ直す
    push rax
    push .done
    retfq
.done:
    movzx eax, word [result]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret

%endif
bios_idt:                                           ; BIOS の割り込み表（0番地から、4byte × 256行）
    dw 0x3FF
    dd 0

saved_rsp dq 0
saved_cr3 dq 0
saved_gdt times 10 db 0
saved_idt times 10 db 0
saved_cs dw 0
saved_ss dw 0
new_mode dw 0
result dw 0

%ifdef QEMU_WIDTH
bits 16
; SeaBIOS のモード一覧にない画素数を Bochs VBE レジスタで設定する
set_qemu_mode:
    mov dx, 0x1CE                                    ; インデックス
    xor ax, ax                                      ; ID
    out dx, ax
    inc dx                                          ; データ
    in ax, dx
    and ax, 0xFFF0
    cmp ax, 0xB0C0
    jne .unsupported

    cld
    mov si, qemu_vbe_registers
    mov cx, (qemu_vbe_registers_end - qemu_vbe_registers) / 4
.write:
    dec dx
    lodsw
    out dx, ax
    inc dx
    lodsw
    out dx, ax
    loop .write
    mov ax, 0x004F
    ret
.unsupported:
    mov ax, 0x014F
    ret

qemu_vbe_registers:
    dw 4, 0                                         ; 解像度変更前に無効化
    dw 1, QEMU_WIDTH
    dw 2, QEMU_HEIGHT
    dw 3, 32                                        ; 1画素 32bit
    dw 4, 0x41                                      ; リニアフレームバッファで有効化
qemu_vbe_registers_end:
%endif

times (KERNEL_LBA - 1) * 512-($-$$) db 0
