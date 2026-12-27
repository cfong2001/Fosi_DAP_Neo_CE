/* The city's drawing for core 1: code and constants alone, at the end of the
 * code RAM (neo_plate::hand). Its entry comes first. */
ENTRY(hand)
MEMORY
{
	HAND (rx) : ORIGIN = 0x0001C000, LENGTH = 0x4000
}
SECTIONS
{
	.text :
	{
		KEEP(*(.text.entry))
		*(.text .text.*)
		*(.rodata .rodata.*)
		. = ALIGN(4);
	} > HAND
	.data : { *(.data .data.* .got .got.*) } > HAND
	.bss : { *(.bss .bss.*) } > HAND
	/DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
ASSERT(SIZEOF(.data) == 0 && SIZEOF(.bss) == 0, "the drawing has no data of its own")
