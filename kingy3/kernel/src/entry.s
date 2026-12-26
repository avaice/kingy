.section .multiboot, "a"
.align 4
.long 0x1BADB002, 3, -(0x1BADB002 + 3)

.section .bss
.align 16
stack: .skip 32768
stack_top:

.text
.globl start
start:
    movl $stack_top, %esp
    pushl $2
    popfl
    cld
    pushl %ebx
    call main
    ud2

# 例外と割り込みの入口。16 バイトごとに 1 つ
.globl vectors
.align 16
vectors:
.set n, 0
.rept 48
    .align 16
    .if n == 1
    jmp debug
    .else
    .if (n == 8) || ((n >= 10) && (n <= 14)) || (n == 17)
    .else
    pushl $0
    .endif
    pushl $n
    jmp common
    .endif
    .set n, n + 1
.endr

# TF を立てたまま sysenter すると、カーネルの最初の命令で入る。TF を消して続ける
debug:
    testb $3, 4(%esp)
    jnz 1f
    andl $~0x100, 8(%esp)
    iretl
1:  pushl $0
    pushl $1

common:
    pushal
    cld
    movl %esp, %ecx
    testb $3, 44(%esp)
    jz 1f
    movl $stack_top, %esp
    pushl %ecx
    call trap
    jmp resume
1:  pushl %ecx
    call kernel_trap
    addl $4, %esp
    popal
    addl $8, %esp
    iretl

# esp は TSS の esp0 を指す。そこには今のプロセスのフレームの終わりが入っている
.globl sysenter_entry
.align 16
sysenter_entry:
    movl (%esp), %esp
    pushl $0x23
    pushl %ecx
    pushl $0x202
    pushl $0x1b
    pushl %edx
    pushl $0
    pushl $0x100
    pushal
    # NT などをアプリから持ち込ませない
    pushl $2
    popfl
    movl %esp, %ecx
    movl $stack_top, %esp
    pushl %ecx
    call trap

resume:
    movl %eax, %esp
    popal
    cmpl $0x100, (%esp)
    jne 1f
    movl 8(%esp), %edx
    movl 20(%esp), %ecx
    sti
    sysexit
1:  addl $8, %esp
    iretl

# 動けるプロセスができるまで割り込みを待つ
.globl wait_interrupt
wait_interrupt:
    sti
    hlt
    cli
    ret
