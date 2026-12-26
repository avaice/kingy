ENTRY(start)
SECTIONS {
    . = 1M;
    .text : { KEEP(*(.multiboot)) *(.text .text.*) }
    .rodata ALIGN(4K) : { *(.rodata .rodata.*) }
    .data ALIGN(4K) : { *(.data .data.*) }
    .bss ALIGN(4K) : { *(.bss .bss.*) *(COMMON) }
    kernel_end = ALIGN(4K);
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
