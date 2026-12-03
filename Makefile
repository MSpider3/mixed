# Variables
BINARY_NAME = mixed
TARGET_DIR = target/release
INSTALL_PATH = /usr/local/bin
# Most this folder may hold (MB); over it, make clears debug builds, then everything
TARGET_LIMIT_MB = 3072

.PHONY: all build install uninstall clean test trim-target

all: build

# Keep this folder under TARGET_LIMIT_MB. Debug builds go first: they rebuild in
# minutes, the release build takes about 20.
trim-target:
	@size=$$(du -sm . 2>/dev/null | cut -f1); \
	if [ "$${size:-0}" -gt $(TARGET_LIMIT_MB) ]; then \
		echo "The folder is $${size} MB, over $(TARGET_LIMIT_MB) MB: clearing debug builds"; \
		cargo clean --profile dev; \
		size=$$(du -sm . 2>/dev/null | cut -f1); \
		if [ "$${size:-0}" -gt $(TARGET_LIMIT_MB) ]; then \
			echo "The folder is still $${size} MB: clearing all builds"; \
			cargo clean; \
		fi; \
	fi

# 1. Compile the highly optimized production binary
build: trim-target
	@echo "Compiling optimized release binary..."
	cargo build --release

# 2. Deploy to the global system environment
install: build
	@echo "Checking if $(INSTALL_PATH) is in PATH..."
	@echo $$PATH | grep -q "$(INSTALL_PATH)" && echo "Path validation passed." || echo "WARNING: $(INSTALL_PATH) is not in your PATH variable!"
	@echo "Installing $(BINARY_NAME) to $(INSTALL_PATH)..."
	@mkdir -p $(INSTALL_PATH)
	@cp -f $(TARGET_DIR)/$(BINARY_NAME) $(INSTALL_PATH)/$(BINARY_NAME)
	@chmod +x $(INSTALL_PATH)/$(BINARY_NAME)
	@echo "Installation successful! You can now run the app from anywhere by typing '$(BINARY_NAME)'."

# 3. Complete system removal
uninstall:
	@echo "Removing $(BINARY_NAME) from $(INSTALL_PATH)..."
	@rm -f $(INSTALL_PATH)/$(BINARY_NAME)
	@echo "Uninstallation successful."

test: trim-target
	cargo test

clean:
	cargo clean
