# hiren — build, install and headless verification.
#
# DESTDIR is a staging prefix: it qualifies file paths only. It must never be
# embedded in installed file contents (notably the systemd unit's ExecStart).

CARGO ?= cargo
CARGO_TARGET_DIR ?= target
PREFIX ?= $(if $(strip $(DESTDIR)),/usr/local,$(HOME)/.local)
export PREFIX DESTDIR CARGO_TARGET_DIR

.PHONY: all build install update upgrade uninstall test check validate screenshot clean

all: build

build:
	$(CARGO) build --locked --release --workspace --features layer-shell

install update: build
	python3 scripts/install.py $@

# Fetch only when explicitly requested. Re-read the updated Makefile.
upgrade:
	git diff --quiet && git diff --cached --quiet || { echo "Commit or stash tracked changes first"; exit 1; }
	git pull --ff-only
	$(MAKE) update

uninstall:
	python3 scripts/install.py uninstall

test:
	$(CARGO) test --workspace

# Headless verification: no compositor, no window, no display server required.
check:
	$(CARGO) check --workspace --all-targets
	$(CARGO) test --workspace
	$(CARGO) run --quiet -p hiren-client -- --validate-themes
	@mkdir -p "$(CARGO_TARGET_DIR)"
	$(CARGO) run --quiet -p hiren-client -- --screenshot default --out "$(CARGO_TARGET_DIR)/hiren-smoke.png"

validate:
	$(CARGO) run --quiet -p hiren-client -- --validate-themes

screenshot:
	@mkdir -p "$(CARGO_TARGET_DIR)"
	$(CARGO) run --quiet -p hiren-client -- --screenshot default --out "$(CARGO_TARGET_DIR)/hiren-smoke.png"

clean:
	$(CARGO) clean
