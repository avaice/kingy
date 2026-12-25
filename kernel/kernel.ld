ENTRY(_start)

SECTIONS {
    /* stage2 が読み込む番地（stage2.asm の KERNEL_ADDR） */
    . = 0x200000;
    __kernel_start = .;

    .head : { /* 見出し。stage2 が読む */
        LONG(0x59474E4B)                     /* "KNGY" */
        LONG(__kernel_file_end - __kernel_start) /* kernel.bin の大きさ */
        LONG(_start)
        LONG(__bss_end)                       /* カーネルの終わり。UEFI のローダーがここまでを確保する */
        KEEP(*(.version))                     /* update.rs の VERSION。更新の確認に出す */
    }
    .text : { *(.text .text.*) }       /* 機械語 */
    .rodata : { *(.rodata .rodata.*) } /* 読み取り専用データ */
    .data   : { *(.got .got.*) *(.data .data.*) } /* 初期値のある変数 */
    __kernel_file_end = .;

    .bss    : {                        /* 初期値が0の変数 */
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        __bss_end = .;
    }
    /* stage2 が見えるようにしている範囲（stage2.asm の BOOT_MAP） */
    ASSERT(__bss_end <= 0x2000000, "kernel: .bss reaches 0x2000000")

    /* いらない情報 */
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment*) }
}
