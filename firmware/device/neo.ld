/*
 * Module 0 layout for the Fosi DAP Neo system core.
 *
 * Stock module 1 loads module 0 from the module table of DP3_V137.img: the
 * code segment to 0x03050000 and the data segment to 0x03004000, then starts
 * it from the two words at 0x03004000 (initial SP, reset address | 1).
 * Every rule of that contract is asserted at the end of this file.
 * See firmware/DESIGN.md.
 */

ENTRY(reset)

/* Overlays (DESIGN.md, "Overlays"). tools/overlay_link.py writes this file
   for the final link from the call graph of a first link, which used
   device/graph/overlays.ld. It sets __code_room and places each overlay's
   code and read-only data in OVERLAY_WINDOW, ahead of .code below, so
   that theirs is the first rule to match. */
INCLUDE overlays.ld

MEMORY
{
    /* Stock SP is 0x03004000, so the stack is the 16 KiB of SYSRAM0 below the
       data segment. No module record in DP3_V137 loads anything here. */
    STACK    (rw) : ORIGIN = 0x03000000, LENGTH = 0x4000
    RAM      (rw) : ORIGIN = 0x03004000, LENGTH = 0x48000
    /* Stock module 0 code length: the update image reserves no more. The
       graph link, which is never packed, takes more. */
    CODE     (rx) : ORIGIN = 0x03050000, LENGTH = __code_room
    /* Where overlays run: RAM that no module record of this image loads,
       from 0x0307A000 up to stock module 8's code at 0x0307E53C, which
       the update path copies there (crates/update/src/stock.rs). Module 1
       and its panel overlay, module 4, ran here before reset; nothing else
       uses it. */
    OVERLAY_WINDOW (rwx) : ORIGIN = 0x0307A000, LENGTH = 0x453C
    /* The top 128 KiB of SYSRAM1's overlay area, which nothing loads. */
    HIGH_RAM (rw) : ORIGIN = 0x0307F000, LENGTH = 0x20000
}

__stack_top = ORIGIN(STACK) + LENGTH(STACK);
__overlay_window = ORIGIN(OVERLAY_WINDOW);
__overlay_window_end = ORIGIN(OVERLAY_WINDOW) + LENGTH(OVERLAY_WINDOW);

SECTIONS
{
    .code ORIGIN(CODE) :
    {
        __code_start = .;
        KEEP(*(.vector_table))
        *(.text .text.*)
        *(.rodata .rodata.*)
        . = ALIGN(4);
        __code_end = .;
    } > CODE

    /* Only the entry vector: module 1 copies this segment and nothing else
       initialises RAM, so mutable globals must start at zero (.bss). */
    .data ORIGIN(RAM) :
    {
        KEEP(*(.entry_vector))
        *(.data .data.*)
    } > RAM

    .bss (NOLOAD) : ALIGN(4)
    {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > RAM

    .high_ram (NOLOAD) :
    {
        *(.high_ram .high_ram.*)
    } > HIGH_RAM

    /DISCARD/ :
    {
        *(.ARM.exidx .ARM.exidx.*)
        *(.ARM.extab .ARM.extab.*)
    }
}

ASSERT(ADDR(.code) == 0x03050000, "code must start at 0x03050000 with the vector table")
ASSERT(__code_end - __code_start == SIZEOF(.code), "the running-code symbols must span .code")
ASSERT(SIZEOF(.code) <= __code_room, "code exceeds the stock module 0 code length 0x29C14")
ASSERT(DEFINED(__neo_graph_link) || __code_room == 0x29C14, "only the graph link may take more code room")
ASSERT(__overlay_window_end == 0x0307E53C, "the overlay window must end at stock module 8's code")
ASSERT(ADDR(.data) == 0x03004000, "the entry vector must load at 0x03004000")
ASSERT(SIZEOF(.data) == 8, "only the 8-byte entry vector may be in .data")
ASSERT(__stack_top == 0x03004000, "the initial SP must be the stock 0x03004000")
ASSERT(__bss_start % 4 == 0 && __bss_end % 4 == 0, "reset zeroes .bss in words")
ASSERT(__bss_end <= 0x0304C000, ".bss must end at or below 0x0304C000")
