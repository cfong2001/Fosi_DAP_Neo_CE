# Core-1 programs.
#
#   make            build every program
#
# SPDX-License-Identifier: GPL-3.0-or-later

BUILD ?= build
PROGRAMS := wav

CROSS ?= arm-none-eabi-
CC := $(CROSS)gcc
OBJCOPY := $(CROSS)objcopy
SIZE := $(CROSS)size
PYTHON ?= python3

WARN := -Wall -Wextra -Werror -Wshadow -Wstrict-prototypes -Wmissing-prototypes -Wcast-align -Wundef
TARGET_CFLAGS := -std=c11 -mcpu=cortex-m3 -mthumb -Os -ffreestanding -nostdlib -fno-common \
	-ffunction-sections -fdata-sections -g $(WARN) -Iinclude -Iruntime -Icodecs
TARGET_LDFLAGS := -mcpu=cortex-m3 -mthumb -nostdlib -Wl,--gc-sections -Wl,--fatal-warnings \
	-Wl,--no-warn-rwx-segments

RUNTIME_SRC := runtime/runtime.c
TARGET_SRC := runtime/startup.c runtime/mailbox.c runtime/port_target.c runtime/libc.c $(RUNTIME_SRC)
CODEC_SRC_wav := codecs/wav/wav.c
HEADERS := $(wildcard include/*.h runtime/*.h codecs/*.h)

all: $(foreach p,$(PROGRAMS),$(BUILD)/$(p).bin)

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

clean:
	rm -rf -- '$(BUILD)'

.PHONY: all clean
.SECONDARY:
