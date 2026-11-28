# Core-1 programs, the host harness and both test runs.
#
#   make            build every program and the host harness
#   make check      check codec pins, generate vectors, run both harnesses
#
# SPDX-License-Identifier: GPL-3.0-or-later

BUILD ?= build
PROGRAMS := wav

CROSS ?= arm-none-eabi-
CC := $(CROSS)gcc
OBJCOPY := $(CROSS)objcopy
SIZE := $(CROSS)size
HOSTCC ?= gcc
PYTHON ?= python3

WARN := -Wall -Wextra -Werror -Wshadow -Wstrict-prototypes -Wmissing-prototypes -Wcast-align -Wundef
TARGET_CFLAGS := -std=c11 -mcpu=cortex-m3 -mthumb -Os -ffreestanding -nostdlib -fno-common \
	-ffunction-sections -fdata-sections -g $(WARN) -Iinclude -Iruntime
TARGET_LDFLAGS := -mcpu=cortex-m3 -mthumb -nostdlib -Wl,--gc-sections -Wl,--fatal-warnings \
	-Wl,--no-warn-rwx-segments
HOST_CFLAGS := -std=c11 -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all \
	-fno-omit-frame-pointer $(WARN) -Iinclude -Iruntime

RUNTIME_SRC := runtime/runtime.c
TARGET_SRC := runtime/startup.c runtime/mailbox.c runtime/port_target.c runtime/libc.c $(RUNTIME_SRC)
CODEC_SRC_wav := codecs/wav/wav.c
ALL_CODEC_SRC := $(CODEC_SRC_wav)
HEADERS := $(wildcard include/*.h runtime/*.h harness/host/*.h)
HOST_SRC := harness/host/registry.c $(RUNTIME_SRC)

all: $(foreach p,$(PROGRAMS),$(BUILD)/$(p).bin) $(BUILD)/host/ce_host

$(BUILD)/target/%.o: %.c $(HEADERS)
	@mkdir -p $(@D)
	$(CC) $(TARGET_CFLAGS) $(if $(filter runtime/libc.c,$<),-fno-tree-loop-distribute-patterns) -c $< -o $@

# $(1) is the program name.
define program
$(BUILD)/$(1).ld: programs/$(1)/$(1).ld.S ld/core1.ld.S include/ce_core1_abi.h
	@mkdir -p $$(@D)
	$(CC) -E -P -x assembler-with-cpp -Iinclude -Ild $$< -o $$@

$(BUILD)/$(1).elf: $(BUILD)/$(1).ld $(patsubst %.c,$(BUILD)/target/%.o,$(TARGET_SRC) $(CODEC_SRC_$(1)) programs/$(1)/program.c)
	$(CC) $(TARGET_LDFLAGS) -T$(BUILD)/$(1).ld -Wl,-Map=$(BUILD)/$(1).map -o $$@ $$(filter %.o,$$^) -lgcc
	$(SIZE) $$@
endef
$(foreach p,$(PROGRAMS),$(eval $(call program,$(p))))

$(BUILD)/%.bin: $(BUILD)/%.elf tools/stamp_image.py harness/abi.py
	$(OBJCOPY) -O binary -j .text -j .data $< $@
	$(PYTHON) tools/stamp_image.py $@

$(BUILD)/host/ce_host: harness/host/ce_host.c $(HOST_SRC) $(ALL_CODEC_SRC) $(HEADERS)
	@mkdir -p $(@D)
	$(HOSTCC) $(HOST_CFLAGS) -o $@ harness/host/ce_host.c $(HOST_SRC) $(ALL_CODEC_SRC)

$(BUILD)/host/test_arena: harness/host/test_arena.c $(HOST_SRC) $(ALL_CODEC_SRC) $(HEADERS)
	@mkdir -p $(@D)
	$(HOSTCC) $(HOST_CFLAGS) -o $@ harness/host/test_arena.c $(HOST_SRC) $(ALL_CODEC_SRC)

vectors: $(BUILD)/vectors/manifest.json
$(BUILD)/vectors/manifest.json: harness/gen_vectors.py harness/vectors.json
	$(PYTHON) harness/gen_vectors.py --out $(BUILD)/vectors

check-host: $(BUILD)/host/ce_host $(BUILD)/host/test_arena vectors
	$(BUILD)/host/test_arena
	$(PYTHON) harness/check.py host --build $(BUILD)

check-emu: check-host $(foreach p,$(PROGRAMS),$(BUILD)/$(p).bin)
	$(PYTHON) harness/emu.py --self-test $(BUILD)/wav.elf $(BUILD)/wav.bin
	$(PYTHON) harness/check.py emu --build $(BUILD)

check-upstream:
	$(PYTHON) tools/check_upstream.py

check: check-upstream check-host check-emu

clean:
	rm -rf -- '$(BUILD)'

.PHONY: all vectors check check-upstream check-host check-emu clean
.SECONDARY:
