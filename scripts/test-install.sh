#!/bin/bash
# Exercise the installer without talking to the session manager.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" PREFIX="$tmp/user prefix"
export CARGO_TARGET_DIR="$tmp/target" PATH="$tmp/bin:$PATH"
unset DESTDIR
mkdir -p "$tmp/bin" "$tmp/target/release"
cat > "$tmp/bin/systemctl" <<'SH'
#!/bin/sh
echo "$*" >> "$HOME.log"
if [ "$2" = restart ] && [ -f "$HOME.fail" ]; then
    rm "$HOME.fail"
    exit 1
fi
SH
chmod +x "$tmp/bin/systemctl"
printf '#!/bin/sh\ntest "$1" = --check-daemon\n' > "$tmp/target/release/hiren-client"
echo v1 > "$tmp/target/release/hiren-daemon"
unit="$XDG_CONFIG_HOME/systemd/user/hiren-daemon.service"
installer() { python3 scripts/install.py "$@"; }
installer install
grep -Fq "ExecStart=\"$PREFIX/bin/hiren-daemon\"" "$unit"
touch "$HOME.fail"
echo v2 > "$tmp/target/release/hiren-daemon"
if installer update >"$tmp/failure" 2>&1; then exit 1; fi
grep -q 'restoring previous files' "$tmp/failure"
grep -qx v1 "$PREFIX/bin/hiren-daemon"
installer update
grep -qx v2 "$PREFIX/bin/hiren-daemon"
mkdir -p "$PREFIX/share/hiren/themes/custom"
installer uninstall
test ! -e "$unit"
test ! -e "$PREFIX/bin/hiren-client"
test -d "$PREFIX/share/hiren/themes/custom"
export PREFIX=/usr DESTDIR="$tmp/stage"
rm "$HOME.log"
installer install
grep -qx 'ExecStart=/usr/bin/hiren-daemon' "$DESTDIR/usr/lib/systemd/user/hiren-daemon.service"
test -f "$DESTDIR/usr/share/hiren/themes/atlus/theme.toml"
installer uninstall
test ! -e "$HOME.log"
