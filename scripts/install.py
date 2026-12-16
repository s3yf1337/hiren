"""Install a matching client, daemon, themes and systemd user unit."""
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack

UNIT = "hiren-daemon.service"
PREFIX = Path(os.environ["PREFIX"])
STAGE = os.environ.get("DESTDIR")
RELEASE = Path(os.environ["CARGO_TARGET_DIR"]) / "release"


def systemctl(*args, check=True):
    return subprocess.run(["systemctl", "--user", *args], check=check).returncode == 0


def check_daemon(client):
    deadline = time.monotonic() + 5
    while True:
        result = subprocess.run([client, "--check-daemon"], stderr=subprocess.PIPE, timeout=7)
        if result.returncode == 0 and systemctl("is-active", "--quiet", UNIT, check=False):
            return
        if time.monotonic() >= deadline:
            break
        time.sleep(0.1)
    raise RuntimeError(f"Daemon failed startup check. {result.stderr.decode(errors='replace')}")


def install(action):
    if action not in {"install", "update", "uninstall"}:
        sys.exit("Expected install, update or uninstall")
    if STAGE and Path(STAGE).resolve() == Path("/"):
        sys.exit("DESTDIR must be a staging directory")
    if not PREFIX.is_absolute() or any(c in str(PREFIX) for c in '\n\r"\\%$') or '..' in PREFIX.parts:
        sys.exit("Use an absolute PREFIX without systemd special characters")
    if not STAGE and os.geteuid() == 0:
        sys.exit("Run make install as your desktop user. Use DESTDIR for packaging.")
    root = Path(STAGE) / PREFIX.relative_to('/') if STAGE else PREFIX
    config = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    unit = (root / "lib/systemd/user" if STAGE else config / "systemd/user") / UNIT
    client = root / "bin/hiren-client"
    daemon = root / "bin/hiren-daemon"
    themes = root / "share/hiren/themes"
    remove = action == "uninstall"
    command = str(PREFIX / "bin/hiren-daemon")
    if " " in command or "\t" in command:
        command = f'"{command}"'
    content = Path(UNIT).read_text().replace("@BINDIR@/hiren-daemon", command)
    files = {client: RELEASE / client.name, daemon: RELEASE / daemon.name}
    for manifest in sorted(Path("hiren-client/themes").glob("*/theme.toml")):
        files[themes / manifest.parent.name] = manifest.parent
    files[unit] = None

    with ExitStack() as stack:
        if remove and not root.exists():
            return
        root.mkdir(parents=True, exist_ok=True)
        fd = os.open(root, os.O_DIRECTORY)
        stack.callback(os.close, fd)
        fcntl.flock(fd, fcntl.LOCK_EX)
        if not STAGE:
            systemctl("show", "--property=Version", "--value")
            enabled = systemctl("is-enabled", "--quiet", UNIT, check=False)
            active = systemctl("is-active", "--quiet", UNIT, check=False)
            if unit.is_symlink():
                sys.exit(f"Refusing to overwrite symlink {unit}")
            if remove and unit.exists() and f"ExecStart={command}\n" not in unit.read_text():
                sys.exit(f"Unit points to another installation. Check PREFIX and {unit}")
            if remove and not unit.exists() and not client.exists() and not daemon.exists():
                return
            if not remove and unit.exists() and unit.read_text() != content:
                backup = unit.with_suffix(".service.previous")
                if not os.path.lexists(backup):
                    shutil.copy2(unit, backup)
                    print(f"Previous unit saved to {backup}")

        # Prepare all replacements on their destination filesystems before publication.
        changes = []
        for dest, source in files.items():
            if remove and not os.path.lexists(dest):
                continue
            if dest.is_dir() and dest.parent != themes:
                sys.exit(f"Expected a file at {dest}")
            dest.parent.mkdir(parents=True, exist_ok=True)
            tmp = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=dest.parent)))
            new = tmp / "new"
            if not remove:
                if source is None:
                    new.write_text(content)
                    new.chmod(0o644)
                elif source.is_dir():
                    shutil.copytree(source, new)
                else:
                    shutil.copyfile(source, new)
                    new.chmod(0o755)
            changes.append((dest, new, tmp / "old"))

        published = []
        try:
            if not STAGE and remove and unit.exists():
                systemctl("disable", "--now", UNIT)
            for dest, new, old in changes:
                if os.path.lexists(dest):
                    if dest.is_dir() and not dest.is_symlink():
                        dest.rename(old)
                    else:
                        os.link(dest, old, follow_symlinks=False)
                        if remove:
                            dest.unlink()
                published.append((dest, old))
                if not remove:
                    new.replace(dest)
            if not STAGE:
                systemctl("daemon-reload")
                if not remove:
                    if not enabled:
                        systemctl("enable", UNIT)
                    systemctl("restart", UNIT)
                    check_daemon(client)
        except BaseException:
            print("Installation failed, restoring previous files", file=sys.stderr)
            if not STAGE and not enabled and not remove:
                systemctl("disable", UNIT, check=False)
            for dest, old in reversed(published):
                if dest.is_dir() and not dest.is_symlink():
                    shutil.rmtree(dest)
                elif os.path.lexists(dest):
                    dest.unlink()
                if os.path.lexists(old):
                    old.replace(dest)
            if not STAGE:
                systemctl("daemon-reload", check=False)
                if enabled:
                    systemctl("enable", UNIT, check=False)
                systemctl("restart" if active else "stop", UNIT, check=False)
            raise
    print(f"{action} complete in {root}")
    if not remove and not STAGE and shutil.which("hiren-client") != str(client):
        print(f"Put {client.parent} first in PATH or launch {client} directly.")


if __name__ == "__main__":
    install(sys.argv[1])
