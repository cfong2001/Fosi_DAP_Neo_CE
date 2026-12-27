# Core-1 programs, the host harness and both test runs.
#
#   make            build every program and the host harness
#   make programs   build only the program images (what firmware/build.sh packs)
#   make check      check codec pins, generate vectors, run both harnesses
#
# Programs and codecs are discovered: adding one touches only its own
# programs/<name>/ or codecs/<name>/ directory. See PORTING.md.
#
# SPDX-License-Identifier: GPL-3.0-or-later

BUILD ?= build

CROSS ?= arm-none-eabi-
CC := $(CROSS)gcc
OBJCOPY := $(CROSS)objcopy
SIZE := $(CROSS)size
HOSTCC ?= gcc
PYTHON ?= python3

WARN := -Wall -Wextra -Werror -Wshadow -Wstrict-prototypes -Wmissing-prototypes -Wcast-align -Wundef
TARGET_CFLAGS := -std=c11 -mcpu=cortex-m3 -mthumb -Os -ffreestanding -nostdlib -fno-common \
	-ffunction-sections -fdata-sections -g $(WARN) -Iinclude -Iruntime
# HAND=1: core 1 draws for core 0 where it would sleep (runtime/hand.h). Use a
# BUILD of its own.
ifeq ($(HAND),1)
TARGET_CFLAGS += -DCE_HAND
LD_CPPFLAGS := -DCE_HAND
endif
TARGET_LDFLAGS := -mcpu=cortex-m3 -mthumb -nostdlib -Wl,--gc-sections -Wl,--fatal-warnings \
	-Wl,--no-warn-rwx-segments
HOST_CFLAGS := -std=c11 -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all \
	-fno-omit-frame-pointer $(WARN) -Iinclude -Iruntime
DEPFLAGS := -MMD -MP

RUNTIME_SRC := runtime/runtime.c runtime/eq.c runtime/limit.c runtime/raise.c
TARGET_SRC := runtime/startup.c runtime/mailbox.c runtime/port_target.c runtime/libc.c $(RUNTIME_SRC)
# Assembly for core 1 only; the host builds eq.c's C kernel instead.
TARGET_ASM := runtime/eq_band.S
HOST_SRC := harness/host/registry.c $(RUNTIME_SRC)

# A program is a directory programs/<name>/ with program.c and <name>.ld.S.
PROGRAMS := $(patsubst programs/%/program.c,%,$(sort $(wildcard programs/*/program.c)))
# The program the emulator's fence self-test and the split test run, and the
# vector the split test plays.
SELF_TEST_PROGRAM := wav
SPLIT_TEST_VECTOR := sine_44k1_s16_2ch.wav

# A codec is a directory codecs/<name>/ with a codec.mk. For each one the
# Makefile sets codec_dir to codecs/<name>, clears the variables below and
# includes the file. Paths start at firmware/core1.
#   codec_src           C sources
#   codec_includes      include directories for the codec's own sources
#   codec_cflags        extra flags for the codec's own sources
#   codec_cflags.<dir>  extra flags for its sources directly in <dir>
#   codec_programs      the programs that link the codec
#   codec_vector_deps   files to build before the vectors, such as an encoder
#                       that the codec.mk builds for its gen_vectors.py
CODECS := $(patsubst codecs/%/codec.mk,%,$(sort $(wildcard codecs/*/codec.mk)))

src_cflags = $(addprefix -I,$(codec_includes)) $(codec_cflags) $(codec_cflags.$(patsubst %/,%,$(dir $(1))))

# $(1) is the codec name.
define codec
codec_dir := codecs/$(1)
codec_src :=
codec_includes :=
codec_cflags :=
codec_programs :=
codec_vector_deps :=
include codecs/$(1)/codec.mk
$$(if $$(codec_src),,$$(error codecs/$(1)/codec.mk sets no codec_src))
$$(if $$(filter-out $$(PROGRAMS),$$(codec_programs)),$$(error codecs/$(1)/codec.mk: no program $$(filter-out $$(PROGRAMS),$$(codec_programs))))
CODEC_SRC_$(1) := $$(codec_src)
CODEC_PROGRAMS_$(1) := $$(codec_programs)
VECTOR_DEPS := $$(VECTOR_DEPS) $$(codec_vector_deps)
$$(foreach s,$$(codec_src),$$(eval SRC_CFLAGS.$$(s) := $$(call src_cflags,$$(s))))
$$(patsubst %.c,$(BUILD)/target/%.o,$$(codec_src)) $$(patsubst %.c,$(BUILD)/host/obj/%.o,$$(codec_src)): codecs/$(1)/codec.mk
endef
VECTOR_DEPS :=
$(foreach c,$(CODECS),$(eval $(call codec,$(c))))

ALL_CODEC_SRC := $(foreach c,$(CODECS),$(CODEC_SRC_$(c)))
program_codec_src = $(foreach c,$(CODECS),$(if $(filter $(1),$(CODEC_PROGRAMS_$(c))),$(CODEC_SRC_$(c))))

all: programs $(BUILD)/host/ce_host

programs: $(foreach p,$(PROGRAMS),$(BUILD)/$(p).bin)

$(BUILD)/target/%.o: %.c
	@mkdir -p $(@D)
	$(CC) $(TARGET_CFLAGS) $(SRC_CFLAGS.$<) $(if $(filter runtime/libc.c,$<),-fno-tree-loop-distribute-patterns) $(DEPFLAGS) -c $< -o $@

$(BUILD)/target/%.o: %.S
	@mkdir -p $(@D)
	$(CC) -mcpu=cortex-m3 -mthumb -g $(DEPFLAGS) -c $< -o $@

$(BUILD)/host/obj/%.o: %.c
	@mkdir -p $(@D)
	$(HOSTCC) $(HOST_CFLAGS) $(SRC_CFLAGS.$<) $(DEPFLAGS) -c $< -o $@

# limit.c's loop is built at O3 (runtime/limit.c), 1,236 bytes more; these
# programs keep it at -Os: mp4 would have 352 bytes of its code window left,
# and AAC plays at most 96 kHz, where the -Os loop takes at most 2.7 % of
# core 1.
SMALL_LIM_PROGRAMS := mp4
$(BUILD)/target/runtime/limit-small.o: runtime/limit.c
	@mkdir -p $(@D)
	$(CC) $(TARGET_CFLAGS) -DCE_LIM_SMALL $(DEPFLAGS) -c $< -o $@

# $(1) is the program name.
define program
$(BUILD)/$(1).ld: programs/$(1)/$(1).ld.S ld/core1.ld.S include/ce_core1_abi.h
	@mkdir -p $$(@D)
	$(CC) -E -P -x assembler-with-cpp $(LD_CPPFLAGS) -Iinclude -Ild $$< -o $$@

PROGRAM_OBJ_$(1) := $(patsubst %.c,$(BUILD)/target/%.o,$(TARGET_SRC) $(call program_codec_src,$(1)) programs/$(1)/program.c) \
	$(patsubst %.S,$(BUILD)/target/%.o,$(TARGET_ASM))
ifneq ($(filter $(1),$(SMALL_LIM_PROGRAMS)),)
PROGRAM_OBJ_$(1) := $$(patsubst %/runtime/limit.o,%/runtime/limit-small.o,$$(PROGRAM_OBJ_$(1)))
endif
$(BUILD)/$(1).elf: $(BUILD)/$(1).ld $$(PROGRAM_OBJ_$(1))
	$(CC) $(TARGET_LDFLAGS) -T$(BUILD)/$(1).ld -Wl,-Map=$(BUILD)/$(1).map -o $$@ $$(filter %.o,$$^) -lgcc
	$(SIZE) $$@
endef
$(foreach p,$(PROGRAMS),$(eval $(call program,$(p))))

$(BUILD)/%.bin: $(BUILD)/%.elf tools/stamp_image.py harness/abi.py
	$(OBJCOPY) -O binary -j .text -j .data $< $@
	$(PYTHON) tools/stamp_image.py $@

HOST_OBJ := $(patsubst %.c,$(BUILD)/host/obj/%.o,$(HOST_SRC) $(ALL_CODEC_SRC))
HOST_TOOLS := ce_host test_arena

$(foreach t,$(HOST_TOOLS),$(BUILD)/host/$(t)): $(BUILD)/host/%: $(BUILD)/host/obj/harness/host/%.o $(HOST_OBJ)
	$(HOSTCC) $(HOST_CFLAGS) -o $@ $^

-include $(patsubst %.o,%.d,$(foreach p,$(PROGRAMS),$(PROGRAM_OBJ_$(p))) $(HOST_OBJ) \
	$(foreach t,$(HOST_TOOLS),$(BUILD)/host/obj/harness/host/$(t).o))

vectors: $(BUILD)/vectors/manifest.json
$(BUILD)/vectors/manifest.json: harness/gen_vectors.py $(wildcard codecs/*/vectors.json codecs/*/gen_vectors.py) \
		$(VECTOR_DEPS)
	$(PYTHON) harness/gen_vectors.py --out $(BUILD)/vectors

check-host: $(BUILD)/host/ce_host $(BUILD)/host/test_arena vectors $(foreach p,$(PROGRAMS),$(BUILD)/$(p).bin)
	$(BUILD)/host/test_arena
	$(PYTHON) tools/raise_coefs.py --check
	$(PYTHON) harness/check.py host --build $(BUILD)

check-emu: check-host
	$(PYTHON) harness/emu.py --self-test $(BUILD)/$(SELF_TEST_PROGRAM).elf $(BUILD)/$(SELF_TEST_PROGRAM).bin
	$(PYTHON) harness/test_split.py --build $(BUILD) --cc $(CC) --ldflags '$(TARGET_LDFLAGS)' \
		$(BUILD)/vectors/$(SPLIT_TEST_VECTOR) $(PROGRAM_OBJ_$(SELF_TEST_PROGRAM))
	$(PYTHON) harness/check.py emu --build $(BUILD)

# The room that the MP4 program of HAND=1 lends (codecs/aac/aac.c).
check-lend: check-host
	$(MAKE) HAND=1 BUILD=$(BUILD)/hand programs
	$(PYTHON) harness/test_lend.py $(BUILD)/hand $(BUILD)

check-upstream:
	$(PYTHON) tools/test_check_upstream.py
	$(PYTHON) tools/check_upstream.py

check: check-upstream check-host check-emu check-lend

clean:
	rm -rf -- '$(BUILD)'

.PHONY: all programs vectors check check-upstream check-host check-emu check-lend clean
.SECONDARY:
