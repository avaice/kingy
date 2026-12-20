bits 16                                             ; 16bit modeにする
org 0x7c00                                          ; このプログラムがどこに置かれる予定か

; ディスク上の配置
;   LBA 0                  : このブートセクタ
;   LBA 1~3                : stage2
;   LBA 4~                 : kernel
;   LBA BOOT_SECTORS~      : FAT32（ユーザー領域）
; KERNEL_SECTORS（kernelのセクタ数）、BOOT_SECTORS（ブート領域のセクタ数）、FAT_SECTORS（FAT32のセクタ数）は dev.sh から -D で渡す
STAGE2_LBA      equ 1
STAGE2_SECTORS  equ 3
KERNEL_LBA      equ 4

    jmp short start                                 ; BPB領域を飛び越える（先頭3byteは jmp short + nop と決まっている）
    nop

    ; BPB（BIOS Parameter Block）の領域
    ; USBメモリをフロッピーとして起動するBIOSは、ここにディスクの形状を書き込んでくることがある。
    ; ここにコードを置くと壊されるので、FAT32のBPBの大きさ（0x5Abyte）まで空けておく
    times 0x5A-($-$$) db 0

start:
    jmp 0x0000:main                                 ; 0x0000をCSに設定して、main番地先へ移動する（mainと打つと、mainのアドレスになる）

main:
    cli                                             ; 割り込み禁止
    xor ax, ax                                      ; ax = 0 にする（axは汎用レジスタ）
    mov ds, ax                                      ; データセグメント
    mov es, ax                                      ; エクストラセグメント
    mov ss, ax                                      ; スタックセグメント
    mov sp, 0x7c00                                  ; スタックの終端は0x7c00（ここから0x0000の方向に向かってstackされていく）
    cld                                             ; 方向フラグを++側にする。lodsbで前から読んでくれるようになる
    sti                                             ; 割り込みOK（BIOSのディスク読み込みは割り込みを使うので、以降は有効のまま）

    mov [boot_drive], dl                            ; dl（起動ドライブの番号が入っている）の値をboot_driveに格納
                                                    ; フロッピーなら0x00、USBメモリやHDDなら0x80

    mov ax, 0x0003                                  ; 80 x 25 テキストモード
    int 0x10                                        ; 画面モード設定

    mov si, msg_boot
    call print

    call detect_disk                                ; LBAで読めるディスクか調べる

    xor ax, ax
    mov es, ax
    mov bx, 0x8000                                  ; ES:BX = 0x0000:0x8000 にstage2を読み込む
    mov ax, STAGE2_LBA                              ; 何セクタ目から読むか
    mov cx, STAGE2_SECTORS                          ; 何セクタ読むか
    call read_sectors

    mov ax, 0x0A00
    mov es, ax
    xor bx, bx
    mov ax, BOOT_SECTORS - 1                        ; 起動USBを識別するID
    mov cx, 1
    call read_sectors

    mov ax, 0x2000
    mov es, ax
    xor bx, bx                                      ; ES:BX = 0x2000:0 = 0x20000 にkernelを読み込む
    mov ax, KERNEL_LBA
    mov cx, KERNEL_SECTORS
    call read_sectors

    mov dl, [boot_drive]                            ; 念のため、stage2にジャンプする前にもういちど読み込んでおく
    jmp 0x8000                                      ; stage2に移動

; -----------------------------------------------------------------------------
; LBA（ディスクの先頭から何セクタ目か）でディスクを読めるか調べる
; 読めないときは、CHS（シリンダ・ヘッド・セクタ）に変換するためにディスクの形状を調べておく
; -----------------------------------------------------------------------------
detect_disk:
    mov ah, 0x41                                    ; 0x41 = 拡張ディスク機能があるか確認
    mov bx, 0x55AA                                  ; お約束の値。対応していればbxが0xAA55になって返ってくる
    mov dl, [boot_drive]
    int 0x13
    jc .chs                                         ; CF=1なら拡張機能なし
    cmp bx, 0xAA55
    jne .chs
    test cl, 1                                      ; cxのbit0 = 0x42（LBAでの読み込み）が使えるか
    jz .chs
    mov byte [use_lba], 1                           ; LBAで読む
    ret

.chs:
    push es                                         ; 0x08はesを書き換えるので退避しておく
    mov ah, 0x08                                    ; 0x08 = ディスクの形状を取得
    mov dl, [boot_drive]
    xor di, di                                      ; BIOSのバグ対策で ES:DI = 0:0 にしておく
    int 0x13
    pop es
    jc .done                                        ; 取得できなければフロッピーの形状（初期値）のまま

    and cx, 0x3F                                    ; clのbit0~5 = 1トラックのセクタ数
    jz .done                                        ; 0だと割り算できないので初期値のまま
    mov [sectors_per_track], cx
    movzx ax, dh                                    ; dh = 最大のヘッド番号（0始まり）
    inc ax                                          ; +1してヘッド数にする（255+1 = 256になるので16bitで計算）
    mov [heads], ax
.done:
    ret

; -----------------------------------------------------------------------------
; ディスクを読む
;   ax    : 読み始めるセクタ（LBA）
;   cx    : 読むセクタ数
;   es:bx : 読み込み先
; -----------------------------------------------------------------------------
read_sectors:
.next:
    call read_one                                   ; 1セクタずつ読む（BIOSによって一度に読める量がまちまちなので）
    inc ax                                          ; 次のセクタへ
    mov dx, es
    add dx, 0x20                                    ; 読み込み先を512byte（= 0x20 × 16byte）進める
    mov es, dx
    loop .next                                      ; cx -= 1 して、0でなければ.nextへ
    ret

; ax のセクタを es:bx に1セクタ読む（失敗したら3回までやり直す）
read_one:
    mov di, 3                                       ; やり直す回数
.retry:
    pusha                                           ; 汎用レジスタを全部退避（int 0x13が壊すので）
    cmp byte [use_lba], 0
    je .chs

    ; LBAで読む: 読み方をDAP（Disk Address Packet）という表に書いてBIOSに渡す
    mov [dap_lba], ax
    mov [dap_offset], bx
    mov [dap_segment], es
    mov si, dap                                     ; DS:SI = DAPの場所
    mov ah, 0x42                                    ; 0x42 = 拡張ディスク読み込み
    mov dl, [boot_drive]
    int 0x13                                        ; 失敗でCF=1
    jmp .check

.chs:
    ; LBA → CHS に変換して読む
    ;   セクタ   = LBA % 1トラックのセクタ数 + 1
    ;   ヘッド   = (LBA / 1トラックのセクタ数) % ヘッド数
    ;   シリンダ = (LBA / 1トラックのセクタ数) / ヘッド数
    xor dx, dx
    div word [sectors_per_track]                    ; ax = 商, dx = 余り
    mov cl, dl
    inc cl                                          ; cl = セクタ番号（1始まり）
    xor dx, dx
    div word [heads]                                ; ax = シリンダ番号, dx = ヘッド番号
    mov dh, dl                                      ; dh = ヘッド番号
    mov ch, al                                      ; ch = シリンダ番号の下位8bit
    shl ah, 6
    or cl, ah                                       ; clのbit6~7 = シリンダ番号の上位2bit
    mov dl, [boot_drive]                            ; どのドライブから読み込むか
    mov ax, 0x0201                                  ; ah = 0x02（ディスク読み込み）, al = 1セクタ
    int 0x13                                        ; 失敗でCF=1

.check:
    popa                                            ; 退避したレジスタを戻す（フラグは変わらない）
    jnc .ok                                         ; CF=0なら成功

    push ax
    xor ah, ah                                      ; 0x00 = ディスクのリセット
    mov dl, [boot_drive]
    int 0x13
    pop ax
    dec di
    jnz .retry                                      ; まだやり直せるなら.retryへ

    mov si, msg_disk_error
    call print
.halt:
    cli
    hlt                                             ; CPUを停止
    jmp .halt                                       ; 無限ループ
.ok:
    ret

; si の文字列を画面に表示する（0で終わり）
print:
    pusha
    mov ah, 0x0E                                    ; 0x0E = 1文字表示してカーソルを進める
    xor bh, bh                                      ; ページ番号 0
.loop:
    lodsb                                           ; siを1byte読んでalに入れる。siは1byte進む
    test al, al                                     ; al AND al を計算してRFLAGSのZF（直前の計算結果が0か？）に格納する
    jz .done                                        ; ZF = 1なら終わり
    int 0x10
    jmp .loop
.done:
    popa
    ret

msg_boot db 'booting KingyOS...', 13, 10, 0          ; 13, 10 = 改行
msg_disk_error db 'disk read error', 0
boot_drive db 0
use_lba db 0                                        ; 1ならLBAで読む
sectors_per_track dw 18                             ; 形状が取れなかったときはフロッピーとみなす
heads dw 2

dap:
    db 0x10                                         ; DAPの大きさ（16byte）
    db 0
    dw 1                                            ; 読むセクタ数
dap_offset dw 0                                     ; 読み込み先（オフセット）
dap_segment dw 0                                    ; 読み込み先（セグメント）
dap_lba dq 0                                        ; 読み始めるセクタ（LBA）

; -----------------------------------------------------------------------------
; パーティションテーブル（MBR）
; USBメモリを「ハードディスク」として起動するBIOSは、ここに起動可能（0x80）な
; パーティションがないと起動ディスクとして認めてくれないことがある
; -----------------------------------------------------------------------------
    times 0x1B8-($-$$) db 0                         ; コードがここを超えるとエラーになる
    dd 0x59474E4B                                   ; ディスクID（"KNGY"）
    dw 0

    ; パーティション1: ブート領域（stage2 と kernel）
    db 0x80                                         ; 0x80 = 起動可能
    db 0x00, 0x02, 0x00                             ; 開始位置のCHS（ヘッド0, セクタ2, シリンダ0 = LBA 1）
    db 0x7F                                         ; パーティションの種類（0x7F = 自作OS向けに空いている番号）
    db 0xFE, 0xFF, 0xFF                             ; 終了位置のCHS（LBAを見てね、という決まった値）
    dd 1                                            ; 開始位置のLBA
    dd BOOT_SECTORS - 1                             ; セクタ数

    ; パーティション2: ユーザー領域（FAT32）
    db 0x00
    db 0xFE, 0xFF, 0xFF                             ; 開始位置のCHS（LBAを見てね）
    db 0x0C                                         ; 0x0C = FAT32（LBA）
    db 0xFE, 0xFF, 0xFF
    dd BOOT_SECTORS
    dd FAT_SECTORS

    times 2 * 16 db 0                               ; パーティション3~4は空

    dw 0xAA55                                       ; ブートシグネチャの0x55 0xAAを書き込む（リトルエンディアンなので逆）
