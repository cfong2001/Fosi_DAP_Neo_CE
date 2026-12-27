/*
 * core1.ld.S: the layout every core-1 program shares.
 *
 * A program's own linker script defines its budget and includes this file:
 *   CE_IN_RING_BYTES, CE_OUT_RING_BYTES   the two rings
 *   CE_STACK_SIZE, CE_ARENA_SIZE          parts of program RAM
 *   CE_LIM_FRAMES                         the limiter's line, CE_LIM_FRAMES_MAX
 *                                         unless the program says less
 *   CE_LAST_FILES, CE_TOLD_TO             objects whose code comes last, and
 *                                         what the program's data RAM ends at
 *                                         for core 0, 0 for nothing yet; both
 *                                         optional (runtime/hand.h)
 * The Makefile runs it through the C preprocessor so the addresses come from
 * ce_core1_abi.h.
 *
 * Budget per program (from ce_core1_abi.h):
 *   code  CE_CODE_SIZE (128 KiB): vectors, header, .text, .rodata, .data image
 *   RAM   CE_PROGRAM_SPACE (248 KiB) less the rings: .data, .bss, arena, stack
 * The image header (CE_PROGRAM in ce_runtime.h) declares the split from the
 * symbols below. Region starts are 4 KiB aligned so an emulator can map each.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_core1_abi.h"

#define CE_RAM_BYTES (CE_PROGRAM_SPACE - CE_IN_RING_BYTES - CE_OUT_RING_BYTES)
#ifndef CE_LIM_FRAMES
#define CE_LIM_FRAMES CE_LIM_FRAMES_MAX
#endif

ENTRY(ce_reset)

MEMORY
{
	CODE (rx) : ORIGIN = CE_CODE_EXEC, LENGTH = CE_CODE_SIZE
	RAM (rw) : ORIGIN = CE_PROGRAM_RAM, LENGTH = CE_RAM_BYTES
}

__ce_ram_bytes = CE_RAM_BYTES;
__ce_lim_frames = CE_LIM_FRAMES;
__ce_in_ring = CE_PROGRAM_RAM + CE_RAM_BYTES;
__ce_in_ring_bytes = CE_IN_RING_BYTES;
__ce_out_ring = __ce_in_ring + CE_IN_RING_BYTES;
__ce_out_ring_bytes = CE_OUT_RING_BYTES;

SECTIONS
{
	.text :
	{
		KEEP(*(.ce_vectors))
		. = CE_IMAGE_HEADER_OFFSET;
		KEEP(*(.ce_header))
#ifdef CE_LAST_FILES
		*(EXCLUDE_FILE(CE_LAST_FILES) .text EXCLUDE_FILE(CE_LAST_FILES) .text.*)
		*(EXCLUDE_FILE(CE_LAST_FILES) .rodata EXCLUDE_FILE(CE_LAST_FILES) .rodata.*)
#else
		*(.text .text.*)
		*(.rodata .rodata.*)
#endif
		. = ALIGN(4);
		/* The program's codec table: every registered entry, then NULL. */
		ce_program_codecs = .;
		KEEP(*(ce_codecs))
		LONG(0)
#ifdef CE_LAST_FILES
		__ce_last = .;
		*(.text .text.* .rodata .rodata.*)
#endif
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
		. = ALIGN(8);
		__ce_lim_line = .;
		. += CE_LIM_FRAMES * 8;
		__ce_bss_end = .;
	} > RAM

	.arena (NOLOAD) :
	{
		. = ALIGN(4096);
		__ce_arena_start = .;
		. += CE_ARENA_SIZE;
		__ce_arena_end = .;
	} > RAM

	__ce_stack_top = CE_PROGRAM_RAM + CE_RAM_BYTES;
	__ce_stack_bottom = __ce_stack_top - CE_STACK_SIZE;
#ifdef CE_TOLD_TO
	__ce_told_to = CE_TOLD_TO;
#else
	__ce_told_to = __ce_stack_bottom;
#endif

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
ASSERT(CE_LIM_FRAMES >= 1 && CE_LIM_FRAMES <= CE_LIM_FRAMES_MAX, "CE_LIM_FRAMES must be 1 to CE_LIM_FRAMES_MAX")
ASSERT(CE_SPLIT_OK(CE_RAM_BYTES, CE_IN_RING_BYTES, CE_OUT_RING_BYTES), "the rings are not powers of two from 4 to 128 KiB, or leave no program RAM")
ASSERT(__ce_out_ring + CE_OUT_RING_BYTES == CE_RAM_BASE + CE_RAM_SIZE, "the PCM ring must end HIGHRAM1")
ASSERT(__ce_arena_end <= __ce_stack_bottom, ".data + .bss + arena + stack exceed the program RAM the rings leave")
