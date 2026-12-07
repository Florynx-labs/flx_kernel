OUTPUT_ARCH(riscv)
ENTRY(_start)

SECTIONS
{
    . = 0x80200000;
    .text : ALIGN(4096) {
        KEEP(*(.text.entry))
        *(.text .text.*)
    }
    .rodata : ALIGN(4096) { *(.rodata .rodata.*) }
    .data : ALIGN(4096) { *(.data .data.*) }
    .bss (NOLOAD) : ALIGN(4096) {
        *(.bss.stack)
        *(.bss .bss.*)
        *(COMMON)
    }
    /DISCARD/ : { *(.eh_frame .eh_frame.*) }
}
