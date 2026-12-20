ENTRY(_start)

SECTIONS {
    /* 0 番地に置くものとして作る。カーネルが、置いた番地に合わせて直す */
    . = 0;

    .kdrv : { KEEP(*(.kdrv)) }         /* driver! が作る見出し。tools/pack_driver.py が読むので、必ず先頭に置く */
    .text : { *(.text .text.*) }       /* 機械語 */
    .rodata : { *(.rodata .rodata.*) } /* 読み取り専用データ */
    .data : { *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) *(.data .data.*) } /* 初期値のある変数 */
    /* リンカが PIE のために作る表。このうち、番地を直す場所の表（.rela.dyn / .rel.dyn）を tools/pack_driver.py が読む */
    .dynsym : { *(.dynsym) }
    .gnu.hash : { *(.gnu.hash) }
    .hash : { *(.hash) }
    .dynstr : { *(.dynstr) }
    .rela.dyn : { *(.rela.dyn) }
    .rel.dyn : { *(.rel.dyn) }
    .dynamic : { *(.dynamic) }
    .bss : { *(.bss .bss.*) *(COMMON) } /* 初期値が0の変数 */

    ASSERT(SIZEOF(.kdrv) > 0, "driver! is missing")

    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment*) }
}
