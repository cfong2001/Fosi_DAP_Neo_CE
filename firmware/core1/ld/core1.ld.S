/*
 * core1.ld.S: the layout every core-1 program shares.
 *
 * A program's own linker script defines CE_STACK_SIZE and CE_ARENA_SIZE and
 * includes this file. The Makefile runs it through the C preprocessor so the
 * addresses come from ce_core1_abi.h.
 *
 * Budget per program (from ce_core1_abi.h):
 *   code  CE_CODE_SIZE (128 KiB): vectors, header, .text, .rodata, .data image
 *   RAM   CE_PROGRAM_RAM..CE_PROGRAM_RAM_END (120 KiB): .data, .bss, arena, stack
 * Region starts are 4 KiB aligned so an emulator can map each one.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_core1_abi.h"

ENTRY(ce_reset)

MEMORY
{
	CODE (rx) : ORIGIN = CE_CODE_EXEC, LENGTH = CE_CODE_SIZE
	RAM (rw) : ORIGIN = CE_PROGRAM_RAM, LENGTH = CE_PROGRAM_RAM_END - CE_PROGRAM_RAM
}

SECTIONS
{
	.text :
	{
		KEEP(*(.ce_vectors))
		. = CE_IMAGE_HEADER_OFFSET;
		KEEP(*(.ce_header))
		*(.text .text.*)
		*(.rodata .rodata.*)
		. = ALIGN(4);
		/* The program's codec table: every registered entry, then NULL. */
		ce_program_codecs = .;
		KEEP(*(ce_codecs))
		LONG(0)
	} > CODE

	.data :
	{
		__ce_data_start = .;
		*(.data .data.*)
		. = ALIGN(4);
		__ce_data_end = .;
	} > RAM AT > CODE
	__ce_data_load = LOADADDR(.data);
	__ce_image_end = LOADADDR(.data) + SIZEOF(.data);

	.bss (NOLOAD) :
	{
		__ce_bss_start = .;
		*(.bss .bss.* COMMON)
		. = ALIGN(4);
		__ce_bss_end = .;
	} > RAM

	.arena (NOLOAD) :
	{
		. = ALIGN(4096);
		__ce_arena_start = .;
		. += CE_ARENA_SIZE;
		__ce_arena_end = .;
	} > RAM

	__ce_stack_bottom = CE_PROGRAM_RAM_END - CE_STACK_SIZE;
	__ce_stack_top = CE_PROGRAM_RAM_END;

	.ARM.attributes 0 : { KEEP(*(.ARM.attributes)) }
	.comment 0 : { *(.comment) }
	/DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}

ASSERT(ADDR(.text) == CE_CODE_EXEC, "core 1 runs its image from address 0")
ASSERT(ce_program_header == CE_CODE_EXEC + CE_IMAGE_HEADER_OFFSET, "the image header must sit at CE_IMAGE_HEADER_OFFSET")
ASSERT(__ce_image_end <= CE_CODE_EXEC + CE_CODE_SIZE, "image is larger than the 128 KiB code window")
ASSERT(__ce_data_start == CE_PROGRAM_RAM, ".data must start program RAM")
ASSERT(CE_STACK_SIZE % 4096 == 0 && CE_STACK_SIZE >= 4096, "CE_STACK_SIZE must be a nonzero multiple of 4 KiB")
ASSERT(CE_ARENA_SIZE % 4096 == 0, "CE_ARENA_SIZE must be a multiple of 4 KiB")
ASSERT(__ce_arena_end <= __ce_stack_bottom, ".data + .bss + arena + stack exceed the 120 KiB program RAM")
