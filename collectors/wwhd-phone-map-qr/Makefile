WWHD_DIR ?= $(HOME)/Games/Ports/TheLegendOfZeldaTheWindWakerHD-ZeldaWWHDRecomp
BUILD_DIR ?= /tmp/wwhd-phone-map-build
MOD_ID := wwhd-phone-map
INSTALL_DIR := $(WWHD_DIR)/data/user/ModManager/Mods/$(MOD_ID)

CC := clang
LD := ld.lld
CFLAGS := --target=powerpc-unknown-eabi -mcpu=750 -mstackrealign -O2 \
	-ffreestanding -fno-builtin -nostdlib -fno-jump-tables \
	-ffunction-sections -fdata-sections -Wall -Wextra \
	-I$(WWHD_DIR)/sdk/guest/include

.PHONY: all validate package install clean

all: $(BUILD_DIR)/pkg/manifest.json $(BUILD_DIR)/pkg/mod.elf

$(BUILD_DIR)/mod.o: src/mod.c
	@mkdir -p $(BUILD_DIR)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD_DIR)/mod.elf: $(BUILD_DIR)/mod.o
	$(LD) -m elf32ppc -r $< -o $@

$(BUILD_DIR)/pkg/manifest.json: manifest.json
	@mkdir -p $(BUILD_DIR)/pkg
	cp $< $@

$(BUILD_DIR)/pkg/mod.elf: $(BUILD_DIR)/mod.elf
	@mkdir -p $(BUILD_DIR)/pkg
	cp $< $@

validate: all
	python3 $(WWHD_DIR)/tools/guestmod/build_guest_mod.py --inspect $(BUILD_DIR)/pkg --json
	python3 $(WWHD_DIR)/tools/guestmod/build_guest_mod.py $(BUILD_DIR)/pkg --out $(BUILD_DIR)/cache --json

package: all
	cd $(BUILD_DIR)/pkg && zip -q -r ../$(MOD_ID).wwhdmod manifest.json mod.elf
	@echo "Packaged: $(BUILD_DIR)/$(MOD_ID).wwhdmod"

install: all
	@mkdir -p $(INSTALL_DIR)
	cp manifest.json $(INSTALL_DIR)/manifest.json
	cp $(BUILD_DIR)/mod.elf $(INSTALL_DIR)/mod.elf
	@echo "Installed to: $(INSTALL_DIR)"

clean:
	rm -rf $(BUILD_DIR)
