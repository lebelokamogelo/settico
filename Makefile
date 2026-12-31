PREFIX  ?= /usr/local
DESTDIR ?=

BIN   = $(DESTDIR)$(PREFIX)/bin/settico
ENTRY = $(DESTDIR)$(PREFIX)/share/applications/settico.desktop
ICON  = $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/settico.svg

.PHONY: build check install uninstall

build:
	cargo build --release --locked

check:
	cargo fmt --check
	cargo clippy --all-targets --locked -- -D warnings
	cargo test --locked

# Does not build, so that `sudo make install` never runs cargo as root.
install:
	install -Dm755 target/release/settico $(BIN)
	install -Dm644 packaging/settico.desktop $(ENTRY)
	install -Dm644 packaging/settico.svg $(ICON)

uninstall:
	rm -f $(BIN) $(ENTRY) $(ICON)

.PHONY: package
package: build
	sh packaging/package.sh
