ENTRY(_start)

SECTIONS {
    /* カーネルのアドレス始点 (stage2で指定した値) */
    . = 0x20000;

    .text : { /* 機械語 */
        KEEP(*(.text._start))
        *(.text .text.*)
    }
    .rodata : { *(.rodata .rodata.*) } /* 読み取り専用データ */
    .data   : { *(.data .data.*) }     /* 初期値のある変数 */

    /* 0x80000 から上は BIOS の領域（EBDA）がありうる */
    ASSERT(. <= 0x80000, "kernel: .data reaches 0x80000")

    /* kernel.bin に入らない .bss は、memory.rs が貸し出さない 1.5MB〜2MB に置く */
    . = 0x180000;
    .bss    : {                        /* 初期値が0の変数 */
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        __bss_end = .;
    }
    ASSERT(__bss_end <= 0x200000, "kernel: .bss reaches 0x200000")

    /* いらない情報 */
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment*) }
}