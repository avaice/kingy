ENTRY(_start)
APP_BASE = DEFINED(KINGY_X86) ? 0x40000000 : 0x8000000000;

SECTIONS {
    /* アプリの番地の始まり（カーネルの paging::USER_BASE と同じ値） */
    . = APP_BASE;

    .header : { KEEP(*(.header)) }     /* kingy::app! が作るヘッダ。カーネルが読むので、必ず先頭に置く */
    .text : { *(.text .text.*) }       /* 機械語 */
    .rodata : { *(.rodata .rodata.*) } /* 読み取り専用データ */
    . = ALIGN(4096);                   /* ここまでをページ単位で、ほかのタスクと共有できるようにする */
    /* 初期値のある変数と、初期値が0の変数。カーネルはファイルの大きさの分しかページを渡さないので、0 の分もファイルに入れる */
    .data : { *(.data .data.*) *(.got .got.*) *(.bss .bss.*) *(COMMON) }

    /* ファイルの最後の 8byte: "KSHR" と、先頭から何 byte を読み取り専用で共有してよいか（.data の始まり） */
    .shared : { LONG(0x5248534B) LONG(ADDR(.data) - APP_BASE) }

    /* カーネルが読み込める大きさ（16MB。kernel の user::APP_SIZE）に収まっているか確かめる */
    ASSERT(. - APP_BASE <= 0x1000000, "app is too large (max 16MB)")

    ASSERT(SIZEOF(.header) > 0, "kingy::app! is missing")

    /DISCARD/ : { *(.eh_frame*) *(.gcc_except_table*) *(.note*) *(.comment*) }
}
